//! Exercise HTTP behavior through the standalone binary.
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn public_files_only() {
    let root = std::env::temp_dir().join(format!("depot-http-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("metadata")).unwrap();
    let hash = "a".repeat(64);
    fs::write(root.join("metadata").join(&hash), "hello").unwrap();
    fs::write(
        root.join("current"),
        format!("repo 2 local 1 2 3\nmetadata/{hash} catalog\nobjects/{hash} x/y/1/main\n"),
    )
    .unwrap();
    fs::write(root.join("secret"), "not public").unwrap();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_depot"))
            .arg(&root)
            .args([
                "--port",
                "0",
                "--artifacts",
                "https://objects.example/releases/",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut url = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    let request = |method: &str, path: &str| {
        let mut socket = TcpStream::connect(url.trim().strip_prefix("http://").unwrap()).unwrap();
        write!(
            socket,
            "{method} /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    assert!(request("GET", "catalog").ends_with("\r\n\r\nhello"));
    let head = request("HEAD", "catalog");
    assert!(head.contains("Content-Length: 5") && head.ends_with("\r\n\r\n"));
    assert!(request("GET", "x/y/1/main").contains(&format!(
        "Location: https://objects.example/releases/{hash}\r\n"
    )));
    assert!(request("POST", "catalog").starts_with("HTTP/1.1 405"));
    for path in ["current", "secret", "%2e%2e/secret", "history/1"] {
        assert!(request("GET", path).starts_with("HTTP/1.1 404"));
    }
    let mut socket = TcpStream::connect(url.trim().strip_prefix("http://").unwrap()).unwrap();
    let get = "GET /catalog HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n";
    write!(
        socket,
        "{get}HEAD /catalog HTTP/1.1\r\nHost: localhost\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.contains("Connection: keep-alive\r\n\r\nhelloHTTP/1.1 200 OK"));
    assert!(response.ends_with("Connection: close\r\n\r\n"));
    for header in ["Content-Length: 1", "Transfer-Encoding: chunked"] {
        let mut socket = TcpStream::connect(url.trim().strip_prefix("http://").unwrap()).unwrap();
        let invalid =
            format!("GET /catalog HTTP/1.1\r\nConnection: keep-alive\r\n{header}\r\n\r\n{get}");
        socket.write_all(invalid.as_bytes()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 400"));
        assert!(!response.contains("hello"));
    }
    drop(server);
    fs::remove_dir_all(root).unwrap();
}
