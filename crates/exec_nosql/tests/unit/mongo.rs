//! What a server that drops connections looks like to callers.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use super::*;

/// Greets like a MongoDB server, and hangs up on the first `find`.
fn hang_up_on_find(mut s: TcpStream) -> std::io::Result<()> {
    let hello = doc! {
        "ismaster": true, "isWritablePrimary": true, "maxBsonObjectSize": 16_777_216,
        "maxMessageSizeBytes": 48_000_000, "maxWriteBatchSize": 100_000,
        "minWireVersion": 0, "maxWireVersion": 21, "ok": 1.0,
    };
    let hello = mongodb::bson::to_vec(&hello).unwrap();
    loop {
        let mut header = [0; 16];
        s.read_exact(&mut header)?;
        let int = |i: usize| i32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let mut body = vec![0; int(0) as usize - 16];
        s.read_exact(&mut body)?;
        // OP_MSG: flags, a section kind, then the document: its length, the
        // type of its first field and that field's name, the command's.
        let message = int(12) == 2013;
        if message && body[10..].starts_with(b"find\0") {
            // Long enough for another find to wait for this connection.
            std::thread::sleep(Duration::from_millis(500));
            return Ok(());
        }
        // Flags and a section kind, or an OP_REPLY's flags, cursor, start
        // and count.
        let (op, start) = if message {
            (2013i32, vec![0; 5])
        } else {
            let mut start = vec![0; 20];
            (start[0], start[16]) = (8, 1);
            (1, start)
        };
        let len = (16 + start.len() + hello.len()) as i32;
        let mut reply = Vec::new();
        for n in [len, 0, int(4), op] {
            reply.extend(n.to_le_bytes());
        }
        reply.extend(start);
        reply.extend(&hello);
        s.write_all(&reply)?;
    }
}

#[tokio::test]
async fn a_cleared_pool_is_a_connect_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            std::thread::spawn(move || hang_up_on_find(s));
        }
    });
    let dsn = format!("mongodb://{at}/shop?maxPoolSize=1&retryReads=false");
    let db = Db::connect(&dsn, 5000).await.unwrap();
    let limits = Limits {
        row_limit: 1,
        timeout_ms: 5000,
        max_affected: 1,
    };
    let body = Value::Null;
    let find = || db.read("find", "orders", &body, limits);
    let (a, b) = tokio::join!(find(), find());
    let errors = [a.err().unwrap(), b.err().unwrap()];
    for e in &errors {
        assert!(matches!(e, SqlError::Connect(_)), "{e:?}");
    }
    // The one that was waiting for the dropped connection.
    assert!(
        errors.iter().any(|e| e.to_string().contains("cleared")),
        "{errors:?}"
    );
}
