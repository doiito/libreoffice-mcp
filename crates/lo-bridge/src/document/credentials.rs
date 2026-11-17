use super::Error;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use reqwest::header::HeaderValue;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::{
    io::Read,
    path::{Component, Path},
    sync::Arc,
};
use zeroize::Zeroizing;

pub(crate) struct Credentials {
    pub tls: rustls::ClientConfig,
    pub authorization: HeaderValue,
}
impl Credentials {
    pub fn load(config: &lomcp_config::Sandbox) -> Result<Self, Error> {
        config.validate().map_err(|_| Error::Config)?;
        let ca = read(
            config.ca_file.as_deref().ok_or(Error::Config)?,
            false,
            256 << 10,
        )?;
        let cert = read(
            config.client_cert_file.as_deref().ok_or(Error::Config)?,
            false,
            256 << 10,
        )?;
        let key = read(
            config.client_key_file.as_deref().ok_or(Error::Config)?,
            true,
            256 << 10,
        )?;
        let token = read(
            config.bearer_token_file.as_deref().ok_or(Error::Config)?,
            true,
            4096,
        )?;
        let certificates = |pem: &[u8]| -> Result<Vec<CertificateDer<'static>>, Error> {
            let certificates = CertificateDer::pem_slice_iter(pem)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::Config)?;
            if certificates.is_empty() || certificates.len() > 16 {
                return Err(Error::Config);
            }
            Ok(certificates)
        };
        let mut roots = rustls::RootCertStore::empty();
        for cert in certificates(&ca)? {
            roots.add(cert).map_err(|_| Error::Config)?;
        }
        let key = PrivateKeyDer::from_pem_slice(&key).map_err(|_| Error::Config)?;
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| Error::Config)?
        .with_root_certificates(roots)
        .with_client_auth_cert(certificates(&cert)?, key)
        .map_err(|_| Error::Config)?;
        // Permit one conventional trailing newline; no trimming that could
        // turn an accidentally multiline credential into a different token.
        let token = token.strip_suffix(b"\n").unwrap_or(&token);
        if token.is_empty() || token.len() > 2048 || !token.iter().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Config);
        }
        let mut bearer = Zeroizing::new(Vec::with_capacity(token.len() + 7));
        bearer.extend_from_slice(b"Bearer ");
        bearer.extend_from_slice(token);
        let mut authorization = HeaderValue::from_bytes(&bearer).map_err(|_| Error::Config)?;
        authorization.set_sensitive(true);
        Ok(Self { tls, authorization })
    }
}

fn read(path: &Path, secret: bool, limit: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    // Native/stdio remains portable. Remote execution fails closed until the
    // non-Unix credential ACL/file-type boundary has its own implementation.
    if !cfg!(unix) || !path.is_absolute() {
        return Err(Error::Config);
    }
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err(Error::Config);
    }
    let mut names = Vec::new();
    for component in components {
        if let Component::Normal(name) = component {
            names.push(name);
        } else {
            return Err(Error::Config);
        }
    }
    let (file, parents) = names.split_last().ok_or(Error::Config)?;
    let mut directory =
        Dir::open_ambient_dir("/", cap_std::ambient_authority()).map_err(|_| Error::Config)?;
    for parent in parents {
        directory = directory
            .open_dir_nofollow(parent)
            .map_err(|_| Error::Config)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let mut file = directory
        .open_with(file, &options)
        .map_err(|_| Error::Config)?;
    let metadata = file.metadata().map_err(|_| Error::Config)?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limit as u64 {
        return Err(Error::Config);
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.uid() != 0 && metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.nlink() != 1
            || metadata.mode() & if secret { 0o077 } else { 0o022 } != 0
        {
            return Err(Error::Config);
        }
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Config)?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err(Error::Config);
    }
    Ok(bytes)
}
