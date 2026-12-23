//! Upload of the message backup for the phone ("Sao lưu tin nhắn từ máy tính", official `uploadBackupChunked`).

use std::time::Duration;

use olaz_crypto::encode_aes;
use olaz_net::request::{is_valid_secret_key, new_multipart_boundary};
use olaz_net::{
    Method, NetError, RequestOptions, Transport, common_params, unwrap_decrypted_response,
};
use serde_json::json;

use crate::{ApiError, ZaloApi};

/// Key in the service map, and the official fallback for a map without it.
const SERVICE: &str = "backuppcmobile";
const DEFAULT_HOST: &str = "https://bkpc2mb.zaloapp.com";
const TIMEOUT: Duration = Duration::from_secs(60);

impl<T: Transport> ZaloApi<T> {
    /// Uploads one chunk; `chunk_id` counts from 1. Returns the server's `error_code`, 0 when it has the chunk.
    pub async fn upload_backup_chunk(
        &self,
        bkid: &str,
        chunk_id: u64,
        total_chunks: u64,
        file_size: u64,
        chunk: &[u8],
    ) -> Result<i64, ApiError> {
        let client = self.client();
        let key = client
            .secret_key()
            .filter(|k| is_valid_secret_key(k))
            .ok_or(NetError::NotAuthenticated)?;
        let batch = json!({"last": i32::from(chunk_id == total_chunks), "chunk_id": chunk_id,
                           "total_chunk": total_chunks, "size": file_size});
        let param = json!({"bkid": bkid, "batch_data": batch.to_string()}).to_string();
        let param = encode_aes(&key, &param).map_err(|_| NetError::InvalidJson)?;
        let boundary = new_multipart_boundary();
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"param\"\r\n\r\n{param}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file_data\"; filename=\"backup_chunk\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(chunk);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let hosts = client.domains().candidates(SERVICE);
        let host = hosts.first().map_or(DEFAULT_HOST, String::as_str);
        let options = RequestOptions {
            method: Method::Post,
            url: format!("{host}/api/backuppc2mb/upload?{}", common_params()),
            body: Some(body),
            content_type: Some(format!("multipart/form-data; boundary={boundary}")),
            timeout: Some(TIMEOUT),
            extra_headers: Vec::new(),
        };
        let response = client.raw_request(options).await?.response;
        if response.status != 200 {
            let status = response.status;
            let body = String::new();
            return Err(NetError::Http { status, body }.into());
        }
        let answer = olaz_json::parse_object(&response.body).ok_or(NetError::InvalidJson)?;
        let answer = unwrap_decrypted_response(&answer, Some(&key));
        Ok(olaz_json::int64(answer.get("error_code")).unwrap_or(-1))
    }
}
