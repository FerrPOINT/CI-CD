use anyhow::{Context, Result};
use pdlc_cli_core::command::ErrorFormat;
use reqwest::{RequestBuilder, Response};
use serde_json::{Value, json};

#[derive(Debug)]
pub struct ApiFailure {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    pub request_id: Option<String>,
}
impl std::fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (message, details) = self
            .message
            .split_once("; details=")
            .map(|(m, d)| (m, Some(d)))
            .unwrap_or((&self.message, None));
        match self.status {
            Some(status) => write!(
                f,
                "API returned {}: ",
                reqwest::StatusCode::from_u16(status)
                    .unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR)
            )?,
            None => write!(f, "Request failed: ")?,
        }
        if let Some(code) = &self.code {
            write!(f, "{code}: ")?;
        }
        write!(f, "{message}")?;
        if let Some(id) = &self.request_id {
            write!(f, "; requestId={id}")?;
        }
        if let Some(details) = details {
            write!(f, "; details={details}")?;
        }
        Ok(())
    }
}
impl std::error::Error for ApiFailure {}

pub fn report(error: &anyhow::Error, format: ErrorFormat, secrets: &[String]) {
    let failure = error.downcast_ref::<ApiFailure>();
    if matches!(format, ErrorFormat::Json) {
        eprintln!(
            "{}",
            json!({"error": {
                "status": failure.and_then(|e| e.status),
                "code": failure.and_then(|e| e.code.as_deref()),
                "message": pdlc_cli_core::command::redact(failure.map(|e|e.message.as_str()).unwrap_or(&error.to_string()), secrets),
                "request_id": failure.and_then(|e| e.request_id.as_deref()).map(|s| pdlc_cli_core::command::redact(s, secrets))
            }})
        );
    } else {
        eprintln!(
            "error: {}",
            pdlc_cli_core::command::redact(&error.to_string(), secrets)
        );
    }
}

pub async fn checked_response(request: RequestBuilder, secrets: &[String]) -> Result<Response> {
    let response = request.send().await.map_err(|error| {
        anyhow::Error::new(error).context(ApiFailure {
            status: None,
            code: Some("TRANSPORT_ERROR".into()),
            message: "Сервис недоступен или превышено время ожидания".into(),
            request_id: None,
        })
    })?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| pdlc_cli_core::command::redact(s, secrets));
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    let envelope = body.get("error").filter(|e| e.is_object()).unwrap_or(&body);
    let field = |key: &str| {
        envelope
            .get(key)
            .and_then(Value::as_str)
            .map(|s| pdlc_cli_core::command::redact(s, secrets))
    };
    Err(ApiFailure {
        status: Some(status.as_u16()),
        code: field("code"),
        message: {
            let mut message = field("message")
                .or_else(|| {
                    body.get("error")
                        .and_then(Value::as_str)
                        .map(|s| pdlc_cli_core::command::redact(s, secrets))
                })
                .unwrap_or_else(|| "Запрос отклонён сервисом".into());
            if let Some(details) = envelope.get("details") {
                message.push_str("; details=");
                let rendered = details
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|d| {
                                d.get("message").and_then(Value::as_str).map(|m| {
                                    match d.get("field").and_then(Value::as_str) {
                                        Some(f) => format!("{f}: {m}"),
                                        None => m.to_owned(),
                                    }
                                })
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_else(|| details.to_string());
                message.push_str(&pdlc_cli_core::command::redact(&rendered, secrets));
            }
            message
        },
        request_id: request_id
            .or_else(|| field("request_id"))
            .or_else(|| field("requestId")),
    }
    .into())
}
pub async fn json_response(request: RequestBuilder, secrets: &[String]) -> Result<Value> {
    let response = checked_response(request, secrets).await?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(json!({"status":"ok"}));
    }
    let bytes = response
        .bytes()
        .await
        .context("Не удалось прочитать ответ")?;
    serde_json::from_slice(&bytes).context("Сервис вернул некорректный JSON")
}
pub async fn bytes_response(request: RequestBuilder, secrets: &[String]) -> Result<Vec<u8>> {
    let response = checked_response(request, secrets).await?;
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(|value| pdlc_cli_core::command::redact(value, secrets));
    Ok(response
        .bytes()
        .await
        .map_err(|_| ApiFailure {
            status: None,
            code: Some("TRANSPORT_ERROR".into()),
            message: "Не удалось получить файл: соединение прервано или превышено время ожидания"
                .into(),
            request_id,
        })?
        .to_vec())
}
