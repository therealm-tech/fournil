//! The API version the runner speaks to an engine older than bollard's default, against a fake
//! one on a Unix socket.

use runner_docker::{Containers, ContainersConfig, ContainersError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

/// The newest API version of the fake engine, as Docker Engine 25's.
const NEWEST: u32 = 44;

/// Answers one request as an engine that knows no API version past `1.NEWEST`: it has no image.
async fn answer(mut stream: UnixStream) {
    let mut request = Vec::new();
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        if stream.read_buf(&mut request).await.unwrap() == 0 {
            return;
        }
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.split_whitespace().nth(1).unwrap();
    let minor = path
        .strip_prefix("/v1.")
        .and_then(|rest| rest.split('/').next())
        .map(|minor| minor.parse::<u32>().unwrap());
    let (status, body) = match minor {
        Some(minor) if minor > NEWEST => (
            "400 Bad Request",
            format!(r#"{{"message":"client version 1.{minor} is too new"}}"#),
        ),
        _ if path.ends_with("/version") => ("200 OK", format!(r#"{{"ApiVersion":"1.{NEWEST}"}}"#)),
        _ => ("404 Not Found", r#"{"message":"no such image"}"#.to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn accepts_an_engine_older_than_the_client() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(answer(stream));
        }
    });
    let docker = runner_docker::client(&socket).unwrap();
    let config = ContainersConfig::new("test", "runs", "image", "tools");

    let connected = Containers::connect(docker, config).await;

    assert!(
        matches!(connected, Err(ContainersError::MissingImage(_))),
        "{:?}",
        connected.err()
    );
}
