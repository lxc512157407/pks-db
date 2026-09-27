use super::*;

/// 读取请求 body 并解析 JSON。
pub(crate) async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    match serde_json::from_slice::<Value>(&collected) {
        Ok(v) => Ok(v),
        Err(e) => Err(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid JSON: {e}")),
        )),
    }
}

/// POST /api/import/upload
///
/// 浏览器文件上传：接收原始文件字节，保存到服务器 /tmp 目录，返回可访问路径。
/// 前端用 fetch + ArrayBuffer 直接上传，无需 multipart 库。
///
/// Query: filename=xxx.csv&format=csv
/// Body: 原始文件字节
pub async fn handle_import_upload<B>(req: Request<B>, _server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let filename = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("filename") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| format!("upload_{}.csv", chrono::Utc::now().format("%Y%m%d%H%M%S")));
    let format = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("format") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            std::path::Path::new(&filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("csv")
                .to_string()
        });

    // 🟡-18.109: body 大小限制——防止 OOM/磁盘耗尽 DoS（对齐 DSQP MAX_DATA_SIZE=16MB）
    const MAX_UPLOAD_SIZE: usize = 100 * 1024 * 1024; // 100MB

    // 读取原始字节
    let bytes = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    if bytes.len() > MAX_UPLOAD_SIZE {
        return Ok(json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &err(&format!(
                "Upload size {} exceeds max {} bytes",
                bytes.len(),
                MAX_UPLOAD_SIZE
            )),
        ));
    }

    // 构建临时路径：/tmp/upload_{timestamp}_{rand}.{ext}
    let ext = std::path::Path::new(&filename)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(|e| format!(".{}", e))
        .unwrap_or_default();
    let base = filename
        .trim_end_matches(&format!(".{}", ext.trim_start_matches('.')))
        .trim_end_matches('.');
    let tmp_name = format!(
        "upload_{}_{}{}",
        chrono::Utc::now().format("%Y%m%d%H%M%S"),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0),
        ext
    );
    // 跨平台临时目录：win32 下落到 %TEMP%，Unix 下落到 /tmp。
    // 原先硬编码 "/tmp" 在 win32 主机上不可写，导致上传始终失败。
    let tmp_path = std::env::temp_dir().join(&tmp_name);

    if let Err(e) = std::fs::write(&tmp_path, &bytes) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("temp file write failed: {e}")),
        ));
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "path": tmp_path.to_string_lossy(),
            "format": format,
            "size": bytes.len(),
        })),
    ))
}
