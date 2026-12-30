//! Read-only HTTP origin for a promoted quartz repository. Bind behind a TLS proxy.
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

struct Depot {
    root: PathBuf,
    artifacts: Option<String>,
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let root = args.next().ok_or(io::Error::other(
        "depot STORE [--port N] [--artifacts HTTPS_BASE]",
    ))?;
    let mut port = 8170;
    let mut artifacts = None;
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or(io::Error::other("missing option value"))?;
        match flag.as_str() {
            "--port" => {
                port = value
                    .parse::<u16>()
                    .map_err(|_| io::Error::other("invalid port"))?
            }
            "--artifacts"
                if value.starts_with("https://")
                    && value.len() > 8
                    && !value.contains(['?', '#', '@'])
                    && value.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                artifacts = Some(value.trim_end_matches('/').to_owned())
            }
            _ => return Err(io::Error::other("invalid depot option")),
        }
    }
    let depot = Depot {
        root: fs::canonicalize(root)?,
        artifacts,
    };
    depot.index()?;
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("http://{}", listener.local_addr()?);
    io::stdout().flush()?;
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for socket in listener.incoming() {
                    let Ok(socket) = socket else { break };
                    let _ = depot.serve(&socket);
                }
            });
        }
    });
    Ok(())
}

fn regular(path: &Path, limit: u64) -> io::Result<File> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(io::Error::other("invalid depot file"));
    }
    File::open(path)
}

impl Depot {
    // Each request holds one snapshot even during an atomic promotion.
    fn index(&self) -> io::Result<String> {
        let mut text = String::new();
        regular(&self.root.join("current"), 16 << 20)?.read_to_string(&mut text)?;
        if !matches!(text.split_whitespace().next(), Some("repo" | "source")) {
            return Err(io::Error::other("expected a promoted repository"));
        }
        Ok(text)
    }

    fn serve(&self, mut socket: &TcpStream) -> io::Result<()> {
        let timeout = Some(Duration::from_secs(5));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let mut reader = BufReader::new(socket);
        for turn in 1..=32 {
            // Keep buffered bytes for the next request, but reset its header limit.
            let mut input = (&mut reader).take(8192);
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut fields = line.split_ascii_whitespace();
            let method = fields.next().unwrap_or("");
            if !matches!(method, "GET" | "HEAD") {
                return empty(socket, "405 Method Not Allowed", "Allow: GET, HEAD\r\n");
            }
            let Some(key) = fields.next().and_then(decode) else {
                return empty(socket, "400 Bad Request", "");
            };
            let version = fields.next();
            if !matches!(version, Some("HTTP/1.0" | "HTTP/1.1")) || fields.next().is_some() {
                return empty(socket, "400 Bad Request", "");
            }
            let mut header = String::new();
            let mut connection = None;
            loop {
                header.clear();
                input.read_line(&mut header)?;
                if header == "\r\n" {
                    break;
                }
                let Some((name, value)) = header.split_once(':') else {
                    return empty(socket, "400 Bad Request", "");
                };
                // Requests have no body. Never parse body bytes as a second GET.
                if name.is_empty()
                    || !name.bytes().all(|b| b.is_ascii_graphic())
                    || name.eq_ignore_ascii_case("transfer-encoding")
                    || (name.eq_ignore_ascii_case("content-length") && value.trim() != "0")
                {
                    return empty(socket, "400 Bad Request", "");
                }
                if name.eq_ignore_ascii_case("connection") {
                    connection = Some(
                        connection.is_none() && value.trim().eq_ignore_ascii_case("keep-alive"),
                    );
                }
            }
            let keep = turn < 32 && version == Some("HTTP/1.1") && connection == Some(true);
            let mode = if keep { "keep-alive" } else { "close" };
            let Ok(index) = self.index() else {
                return empty(socket, "503 Service Unavailable", "");
            };
            let Some((dir, hash)) = lookup(&index, &key) else {
                return empty(socket, "404 Not Found", "");
            };
            if dir == "objects"
                && let Some(base) = &self.artifacts
            {
                return empty(
                    socket,
                    "307 Temporary Redirect",
                    &format!("Location: {base}/{hash}\r\n"),
                );
            }
            let parent = self.root.join(dir);
            if !parent.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return empty(socket, "503 Service Unavailable", "");
            }
            let Ok(file) = regular(&parent.join(hash), 16 << 20) else {
                return empty(socket, "503 Service Unavailable", "");
            };
            let len = file.metadata()?.len();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nContent-Type: application/octet-stream\r\nETag: \"{hash}\"\r\nCache-Control: no-cache\r\nConnection: {mode}\r\n\r\n"
            )?;
            if method == "GET" && io::copy(&mut file.take(len), &mut socket)? != len {
                break;
            }
            if !keep {
                break;
            }
        }
        Ok(())
    }
}

// Only fixed directory names and hex digests from the index become filesystem paths.
fn lookup<'a>(index: &'a str, key: &str) -> Option<(&'a str, &'a str)> {
    let entry = index
        .lines()
        .skip(1)
        .filter_map(|s| s.split_once(' '))
        .find(|(_, name)| *name == key)?
        .0;
    let (dir, hash) = entry.split_once('/')?;
    (matches!(dir, "objects" | "metadata")
        && hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some((dir, hash))
}

fn decode(path: &str) -> Option<String> {
    let mut input = path.strip_prefix('/')?.bytes();
    let mut key = Vec::new();
    while let Some(b) = input.next() {
        if b == b'%' {
            let hi = (input.next()? as char).to_digit(16)?;
            let lo = (input.next()? as char).to_digit(16)?;
            key.push((hi * 16 + lo) as u8);
        } else {
            key.push(b);
        }
    }
    String::from_utf8(key).ok()
}

fn empty(mut socket: &TcpStream, status: &str, extra: &str) -> io::Result<()> {
    write!(
        socket,
        "HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

#[test]
fn only_indexed_objects_are_addressable() {
    let index = format!(
        "repo 2 demo 1 2 3\nobjects/{} app/λ file\n../secret secret\n",
        "a".repeat(64)
    );
    assert!(lookup(&index, &decode("/app/%CE%BB%20file").unwrap()).is_some());
    for path in ["/secret", "/current", "/%2e%2e/key", "/history/1"] {
        assert!(lookup(&index, &decode(path).unwrap()).is_none());
    }
    assert!(decode("/%af").is_none());
}
