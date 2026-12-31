use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub async fn serve_json(
    listener: &TcpListener,
    status: u16,
    media: &str,
    response: &str,
) -> (String, Value) {
    serve_json_with(listener, status, media, |_| response.to_owned()).await
}

pub async fn serve_json_with(
    listener: &TcpListener,
    status: u16,
    media: &str,
    reply: impl FnOnce(&Value) -> String,
) -> (String, Value) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let (header, value) = read_request(&mut stream).await;
    write_response(&mut stream, status, media, &reply(&value)).await;
    (header, value)
}

pub async fn write_response(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    media: &str,
    body: &str,
) {
    let head = format!(
        "HTTP/1.1 {status} Mock\r\nContent-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let _ = stream.write_all(body.as_bytes()).await;
}

pub async fn read_request(stream: &mut tokio::net::TcpStream) -> (String, Value) {
    let mut request = Vec::new();
    let body_start = read_head(stream, &mut request).await;
    let header = std::str::from_utf8(&request[..body_start])
        .unwrap()
        .to_ascii_lowercase();
    assert!(header.contains("content-type: application/json\r\n"));
    let length = header
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    while request.len() < body_start + length {
        assert!(stream.read_buf(&mut request).await.unwrap() > 0);
    }
    (
        header,
        serde_json::from_slice(&request[body_start..]).unwrap(),
    )
}

async fn read_head(stream: &mut tokio::net::TcpStream, request: &mut Vec<u8>) -> usize {
    loop {
        assert!(stream.read_buf(request).await.unwrap() > 0);
        if let Some(i) = request.windows(4).position(|s| s == b"\r\n\r\n") {
            break i + 4;
        }
    }
}
