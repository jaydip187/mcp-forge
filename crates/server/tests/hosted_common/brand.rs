//! The operator's branding: one per database, so tests that set it take
//! turns and start from nothing set.

use forge_core::BrandImage;
use reqwest::Method;
use serde_json::{json, Value};
use tokio::sync::{Mutex, MutexGuard};

use super::{Hosted, BASE, BOOT};

static ONE: Mutex<()> = Mutex::const_new(());

/// Keeps other tests of this file away, with nothing set.
pub async fn alone(h: &Hosted) -> MutexGuard<'static, ()> {
    let one = ONE.lock().await;
    h.ok(Method::DELETE, "/branding", Value::Null).await;
    one
}

pub async fn set(h: &Hosted, body: Value) -> Value {
    h.ok(Method::PUT, "/branding", body).await
}

/// The invented brand of the design's mockups, without images.
pub async fn harborline(h: &Hosted) {
    set(
        h,
        json!({ "product_name": "Harborline", "primary_color": "#17635a" }),
    )
    .await;
}

/// A PNG as far as the header goes; `mark` makes its bytes differ.
pub fn png(width: u32, height: u32, mark: &str) -> Vec<u8> {
    let chunk = |kind: &[u8], data: &[u8]| {
        let len = (data.len() as u32).to_be_bytes();
        [&len[..], kind, data, &[0; 4]].concat()
    };
    let size = [width.to_be_bytes(), height.to_be_bytes()].concat();
    let ihdr = [&size[..], &[8, 6, 0, 0, 0]].concat();
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &ihdr),
        chunk(b"IDAT", mark.as_bytes()),
    ]
    .concat()
}

/// Uploads an image as the operator: status and JSON answer.
pub async fn upload(h: &Hosted, kind: BrandImage, bytes: Vec<u8>) -> (u16, Value) {
    let r = h
        .http(BASE)
        .put(h.url(BASE, &format!("/operator/v1/branding/{}", kind.as_str())))
        .bearer_auth(BOOT)
        // Wrong on purpose: only the bytes count.
        .header("content-type", "image/jpeg")
        .body(bytes)
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}
