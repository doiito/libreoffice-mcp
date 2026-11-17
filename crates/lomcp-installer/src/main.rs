#[cfg(all(target_os = "linux", target_env = "musl"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(unix)]
const ALLOCATOR_NAME: &str = if cfg!(all(target_os = "linux", target_env = "musl")) {
    "mimalloc"
} else {
    "system"
};

#[cfg(unix)]
mod unix;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    lomcp_allocator_policy::configure();
    unix::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("offline installer requires Linux");
    std::process::ExitCode::FAILURE
}
