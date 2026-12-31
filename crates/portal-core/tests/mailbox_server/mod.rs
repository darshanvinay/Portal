//! Answers like `apps/mailbox` does, without checking signatures.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

type Mailboxes = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Returns the server's address. To test the real server, start it with
/// `npm run dev` in `apps/mailbox` and set `PORTAL_TEST_MAILBOX` to its address.
pub async fn start() -> String {
    if let Ok(url) = std::env::var("PORTAL_TEST_MAILBOX") {
        return url;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mailboxes = Mailboxes::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, mailboxes.clone()));
        }
    });
    url
}

async fn answer(mut stream: TcpStream, mailboxes: Mailboxes) -> Option<()> {
    let mut request = Vec::new();
    let end = loop {
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
        stream
            .read_buf(&mut request)
            .await
            .ok()
            .filter(|n| *n > 0)?;
    };
    let head = String::from_utf8(request[..end].to_vec())
        .ok()?
        .to_lowercase();
    let mut words = head.split_whitespace();
    let (method, path) = (words.next()?, words.next()?);
    let (address, query) = path.split_once('?').unwrap_or((path, ""));

    let (status, body) = if method == "put" {
        let length = head.split("content-length: ").nth(1)?;
        let length: usize = length.lines().next()?.parse().ok()?;
        while request.len() < end + length {
            stream
                .read_buf(&mut request)
                .await
                .ok()
                .filter(|n| *n > 0)?;
        }
        let message = request[end..].to_vec();
        let mut mailboxes = mailboxes.lock().unwrap();
        match mailboxes.get(address) {
            Some(old) if time(old) >= time(&message) => (409, time(old).to_string().into_bytes()),
            _ => {
                mailboxes.insert(address.into(), message);
                (204, vec![])
            }
        }
    } else {
        let after: u64 = query.strip_prefix("after=")?.parse().ok()?;
        match mailboxes.lock().unwrap().get(address) {
            None => (404, vec![]),
            Some(message) if time(message) <= after => (204, vec![]),
            Some(message) => (200, message.clone()),
        }
    };
    let length = body.len();
    let head =
        format!("HTTP/1.1 {status} -\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n");
    stream.write_all(head.as_bytes()).await.ok()?;
    stream.write_all(&body).await.ok()
}

fn time(message: &[u8]) -> u64 {
    u64::from_be_bytes(message[64..72].try_into().unwrap())
}
