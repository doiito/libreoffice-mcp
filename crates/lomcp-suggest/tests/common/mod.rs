#![allow(dead_code)]
use lomcp_suggest::{
    Input, Occurrence, Priority, TagContext,
    plan::{Limits, Plan, PromptAsset},
    provider::{Format, HttpConfig, Protocol},
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
pub fn plan(hints: &str) -> Plan {
    let context = TagContext {
        tag: "project".into(),
        priority: Priority::Normal,
        title: None,
        occurrences: vec![Occurrence {
            part: "word/document.xml".into(),
            paragraph_1based: 1,
            before: "".into(),
            after: "".into(),
            style: None,
            section: None,
            sibling_tags: vec![],
            sibling_tags_truncated: false,
        }],
        automatic_text_eligible: true,
    };
    let input = Input {
        opt_in: true,
        tag_whitelist: BTreeSet::from(["project".into()]),
        hints: hints.into(),
        ..Default::default()
    };
    Plan::prepare(
        &[context],
        &input,
        Limits::default(),
        PromptAsset::load("1.0.0").unwrap(),
    )
    .unwrap()
}
pub fn config(endpoint: String, protocol: Protocol) -> HttpConfig {
    HttpConfig {
        protocol,
        endpoint,
        model: "operator-model".into(),
        api_key_env: "UNIT_ONLY_KEY".into(),
        format: Format::JsonSchema,
        openai_token_field: Default::default(),
        allow_loopback_http: true,
        timeout_secs: 3,
        anthropic_version: if protocol == Protocol::AnthropicMessages {
            Some("2026-10-21".into())
        } else {
            None
        },
    }
}
pub fn content() -> String {
    json!({"values":{"project":"EAST"},"evidence":{"project":"project: EAST;"},"uncertain":[]})
        .to_string()
}
pub fn envelope(protocol: Protocol) -> serde_json::Value {
    match protocol {
        Protocol::OpenAiChat => {
            json!({"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":content()}}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}})
        }
        Protocol::AnthropicMessages => {
            json!({"type":"message","role":"assistant","content":[{"type":"text","text":content()}],"stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}})
        }
    }
}
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub hang: bool,
    pub delay: Duration,
    pub chunked: bool,
    pub truncate_body_after: Option<usize>,
}
impl Reply {
    pub fn json(value: serde_json::Value) -> Self {
        Self {
            status: 200,
            headers: vec![],
            body: value.to_string().into_bytes(),
            hang: false,
            delay: Duration::ZERO,
            chunked: false,
            truncate_body_after: None,
        }
    }
}
pub struct Server {
    pub endpoint: String,
    pub requests: mpsc::Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Server {
    pub fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            for reply in replies {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if done.load(Ordering::Acquire) || Instant::now() >= deadline {
                                return;
                            }
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => return,
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut data = Vec::new();
                let mut chunk = [0; 4096];
                let header = loop {
                    let n = match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    data.extend_from_slice(&chunk[..n]);
                    if let Some(at) = data.windows(4).position(|b| b == b"\r\n\r\n") {
                        break at + 4;
                    }
                    if data.len() > 65536 {
                        return;
                    }
                };
                let text = String::from_utf8_lossy(&data[..header]);
                let length = text
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                    })
                    .unwrap();
                if length > 1024 * 1024 {
                    return;
                }
                while data.len() < header + length {
                    let n = match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    data.extend_from_slice(&chunk[..n]);
                }
                let _ = tx.send(data);
                if reply.hang {
                    while !done.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(1));
                    }
                    return;
                }
                thread::sleep(reply.delay);
                let mut head = format!("HTTP/1.1 {} Result\r\nConnection: close\r\n", reply.status);
                if !reply
                    .headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                {
                    head.push_str("Content-Type: application/json\r\n");
                }
                for (name, value) in reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                if reply.chunked {
                    head.push_str("Transfer-Encoding: chunked\r\n\r\n");
                    let _ = stream.write_all(head.as_bytes());
                    for part in reply.body.chunks(4096) {
                        if stream
                            .write_all(format!("{:x}\r\n", part.len()).as_bytes())
                            .and_then(|_| stream.write_all(part))
                            .and_then(|_| stream.write_all(b"\r\n"))
                            .is_err()
                        {
                            break;
                        }
                    }
                    let _ = stream.write_all(b"0\r\n\r\n");
                } else {
                    head.push_str(&format!("Content-Length: {}\r\n\r\n", reply.body.len()));
                    let _ = stream.write_all(head.as_bytes());
                    let count = reply
                        .truncate_body_after
                        .unwrap_or(reply.body.len())
                        .min(reply.body.len());
                    let _ = stream.write_all(&reply.body[..count]);
                }
            }
        });
        Self {
            endpoint: format!("http://{address}/completion"),
            requests: rx,
            stop,
            thread: Some(thread),
        }
    }
    pub fn request(&self) -> (String, serde_json::Value) {
        let raw = self.requests.recv_timeout(Duration::from_secs(3)).unwrap();
        let at = raw.windows(4).position(|b| b == b"\r\n\r\n").unwrap() + 4;
        (
            String::from_utf8(raw[..at].into())
                .unwrap()
                .to_ascii_lowercase(),
            serde_json::from_slice(&raw[at..]).unwrap(),
        )
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
