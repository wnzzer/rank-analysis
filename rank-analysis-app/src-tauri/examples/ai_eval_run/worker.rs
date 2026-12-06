//! worker 中转调用（同 TS `scripts/ai-eval/worker.ts` 的无密钥分支）：POST 到中转**根路径**，
//! OpenAI 兼容请求体 + `enable_thinking: false`，按字节切行解析 SSE 拼出全文。
//! 不走 3b-1 `stream_chat` 的原因见计划决定 1（`Custom` 固定拼 `/chat/completions`、不发 `enable_thinking`）。

use std::time::Duration;

use futures::StreamExt;
use rank_analysis_lib::match_analysis::js::js_trim;
use serde_json::{json, Value};

/// worker 中转地址（同 TS `WORKER`）
pub const WORKER_URL: &str = "https://ai.nuliyangguang.top";
/// 单次请求总超时（同 TS `REQ_TIMEOUT_MS`）；DashScope 直连也用它覆盖 `stream_chat` 的 60s
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// 与 Node `fetch` 一致：不走环境代理
pub fn worker_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("建 HTTP 客户端")
}

/// 一次流式调用，返回全文；非 2xx 为 `Err("HTTP <状态码>")`（同 TS）
pub async fn worker_chat(
    client: &reqwest::Client,
    url: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, String> {
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "stream": true,
        // 同 app build_request_body：混合思考模型关思考
        "enable_thinking": false
    });
    let resp = client
        .post(url)
        .timeout(REQUEST_TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.without_url().to_string())?;
        buf.extend_from_slice(&chunk);
        // 按字节找换行再解码：多字节字符跨块时不会被拆坏（同 TS TextDecoder stream 模式）
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            push_delta(&String::from_utf8_lossy(&line), &mut content);
        }
    }
    // 流结束时残留的半行丢弃（同 TS：done 后不再处理 buf）
    Ok(content)
}

/// 一行 SSE：`data: {...}` 取 `choices[0].delta.content`；`[DONE]`、心跳、坏 JSON 忽略
fn push_delta(line: &str, content: &mut String) {
    let t = js_trim(line);
    if t == "data: [DONE]" {
        return;
    }
    let Some(data) = t.strip_prefix("data: ") else {
        return;
    };
    if let Ok(v) = serde_json::from_str::<Value>(data) {
        if let Some(s) = v["choices"][0]["delta"]["content"].as_str() {
            content.push_str(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 读完一个请求（头 + Content-Length 指定的体），返回整段文本
    async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// 本机假中转：收一个请求，按 `parts` 分块回写（块间 30ms），返回地址与请求文本
    async fn mock(parts: Vec<Vec<u8>>) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_request(&mut sock).await;
            let _ = tx.send(req);
            for p in parts {
                sock.write_all(&p).await.unwrap();
                sock.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let _ = sock.shutdown().await;
        });
        (url, rx)
    }

    #[tokio::test]
    async fn worker_chat_concatenates_sse_deltas_across_chunks() {
        let head =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                .to_vec();
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n: keep-alive\ndata: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\ndata: [DONE]\n"
            .as_bytes()
            .to_vec();
        // 在「你」（E4 BD A0）的 UTF-8 中间切开，验证跨块不乱码
        let cut = body.iter().position(|b| *b == 0xE4).unwrap() + 1;
        let (url, rx) = mock(vec![head, body[..cut].to_vec(), body[cut..].to_vec()]).await;
        let out = worker_chat(&worker_client(), &url, "m1", "sys", "用户")
            .await
            .unwrap();
        assert_eq!(out, "你好，世界");
        let req = rx.await.unwrap();
        assert!(req.starts_with("POST / "), "{req}");
        assert!(req.contains("\"enable_thinking\":false"));
        assert!(req.contains("\"stream\":true"));
        assert!(req.contains("\"model\":\"m1\""));
    }

    #[tokio::test]
    async fn worker_chat_reports_http_status() {
        let (url, _rx) = mock(vec![
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
        ])
        .await;
        assert_eq!(
            worker_chat(&worker_client(), &url, "m", "s", "u").await,
            Err("HTTP 500".to_string())
        );
    }
}
