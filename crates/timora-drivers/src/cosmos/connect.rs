//! Opens an account and finds words for what can go wrong.

use std::error::Error;

use azure_data_cosmos::{
    AccountReference, CosmosClient, CosmosError, CosmosRuntime, RoutingStrategy,
    options::{BinaryEncodingOptions, ConnectionPoolOptions, ServerCertificateValidation},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use secrecy::ExposeSecret as _;
use serde_json::Value as Json;
use timora_core::{ConnectionOptions, DriverError, ErrorKind};

use super::address;

/// The library's number for an answer to a query that it would have to hold in memory
/// without knowing how much that is.
const NEEDS_A_LIMIT: u16 = 20125;

/// Keys are written in Base64.
pub(super) fn is_key(text: &str) -> bool {
    !text.is_empty() && STANDARD.decode(text).is_ok()
}

pub(super) async fn connect(options: &ConnectionOptions) -> Result<CosmosClient, DriverError> {
    let key = options.password.expose_secret().trim();
    if !is_key(key) {
        return Err(DriverError::new(
            ErrorKind::Authentication,
            "This is not a complete account key. Copy the primary or secondary key of the \
             account again.",
        ));
    }
    let endpoint = address::endpoint(options).parse().map_err(|_| {
        DriverError::new(ErrorKind::Connect, "This is not the address of an account.")
    })?;
    let certificate = match options.trust_server_certificate {
        // Only ever for an emulator on this computer.
        true => ServerCertificateValidation::RequiredUnlessEmulator,
        false => ServerCertificateValidation::Required,
    };
    let pool = ConnectionPoolOptions::builder()
        .with_server_certificate_validation(certificate)
        // The library tries HTTP/2 first. If the other side only knows HTTP/1.1, whether it
        // notices depends on timing, and connecting fails now and then.
        .with_is_http2_allowed(false)
        .build()
        .map_err(|error| connect_error(&error))?;
    let runtime = CosmosRuntime::builder().with_connection_pool(pool);
    let runtime = runtime
        .build()
        .await
        .map_err(|error| connect_error(&error))?;
    let account = AccountReference::with_authentication_key(endpoint, key.to_owned());
    CosmosClient::builder()
        .with_runtime(runtime)
        // It only saves a little traffic, and the emulator for Linux cannot do it.
        .with_binary_encoding_options(BinaryEncodingOptions::new().with_enabled(false))
        // The order that the account itself has for its regions.
        .build(account, RoutingStrategy::PreferredRegions(Vec::new()))
        .await
        .map_err(|error| connect_error(&error))
}

fn connect_error(error: &CosmosError) -> DriverError {
    let status = error.status();
    if !error.is_from_wire() || status.is_unauthorized() {
        return error_for_user(error, "");
    }
    let text = match status.is_forbidden() || status.is_throttled() {
        true => error_for_user(error, "").message,
        false => "Something else than Azure Cosmos DB answered at this address.".into(),
    };
    DriverError::new(ErrorKind::Connect, text)
}

/// `query` is the text that was sent, to find the line of an error in it.
pub(super) fn error_for_user(error: &CosmosError, query: &str) -> DriverError {
    let status = error.status();
    let code = u32::from(u16::from(status.status_code()));
    let sub_status = status.sub_status().map(|status| status.value());
    if !error.is_from_wire() {
        if sub_status == Some(NEEDS_A_LIMIT) {
            return DriverError::new(
                ErrorKind::Server,
                "Timora has to hold the whole answer to this query in memory, so it needs a limit \
                 of up to 100,000. Add one with TOP, as in SELECT DISTINCT TOP 1000, or sort the \
                 result with ORDER BY.",
            );
        }
        let mut cause = error.source();
        while let Some(deeper) = cause.and_then(Error::source) {
            cause = Some(deeper);
        }
        return match (cause, code) {
            (Some(cause), 408 | 500..) => unreachable(&cause.to_string()),
            (None, 408 | 503 | 504) => unreachable("it does not answer"),
            _ => DriverError::new(ErrorKind::Server, error.to_string()),
        };
    }
    let body = error
        .response()
        .and_then(|response| response.body().clone().single().ok());
    let body = body.map(|body| String::from_utf8_lossy(&body).into_owned());
    let (text, start) = match body.filter(|body| !body.trim().is_empty()) {
        Some(body) => message(&body),
        None => message(&error.to_string()),
    };
    if status.is_unauthorized() {
        return DriverError::new(
            ErrorKind::Authentication,
            match text.contains("Local Authorization is disabled") {
                true => {
                    "This account does not accept keys, only sign-in with Microsoft Entra ID, \
                     which Timora cannot do yet."
                }
                // The words of the server show what was signed, which helps nobody.
                false => "Azure Cosmos DB did not accept the account key.",
            },
        );
    }
    if status.is_throttled() {
        return DriverError {
            code: Some(code),
            ..DriverError::new(
                ErrorKind::Server,
                "Too many request units were used in a short time, so Azure Cosmos DB refuses more \
                 for now. Try again in a moment.",
            )
        };
    }
    DriverError {
        code: Some(code),
        line: start.map(|start| {
            let lines = query
                .chars()
                .take(start)
                .filter(|character| *character == '\n');
            u32::try_from(lines.count() + 1).unwrap_or(u32::MAX)
        }),
        ..DriverError::new(ErrorKind::Server, text)
    }
}

fn unreachable(cause: &str) -> DriverError {
    let is_certificate = cause.contains("certificate") || cause.contains("Certificate");
    DriverError::new(
        match is_certificate {
            true => ErrorKind::Certificate,
            false => ErrorKind::Connect,
        },
        format!(
            "The account cannot be reached: {}.",
            cause.trim_end_matches('.')
        ),
    )
}

/// The words of the server without what is around them, and where in the query the
/// first error is.
fn message(text: &str) -> (String, Option<usize>) {
    let text = text.split_once("Details: ").map_or(text, |(_, rest)| rest);
    let text = text.trim();
    let text = text.strip_prefix("Message: ").unwrap_or(text);
    let Some(Ok(Json::Object(json))) = serde_json::Deserializer::from_str(text).into_iter().next()
    else {
        // Numbers of the request, for the support of Azure.
        let end = text.find("ActivityId:").unwrap_or(text.len());
        let text = text[..end].trim_end_matches([' ', '\r', '\n', ',']);
        return (text.to_owned(), None);
    };
    if let Some(Json::Array(errors)) = json.get("errors") {
        let texts = errors.iter().filter_map(|error| {
            let text = error.get("message")?.as_str()?;
            Some(match error.get("code").and_then(Json::as_str) {
                Some(code) => format!("{text} ({code})"),
                None => text.to_owned(),
            })
        });
        let start = errors.iter().find_map(|error| {
            let start = error.get("location")?.get("start")?.as_u64()?;
            usize::try_from(start).ok()
        });
        return (texts.collect::<Vec<_>>().join(" "), start);
    }
    match json.get("message").and_then(Json::as_str) {
        Some(inner) => message(inner),
        None => (text.to_owned(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_words_of_the_server() {
        let syntax = r#"400: Cosmos DB returned HTTP 400: Unknown. Details: {"code":"BadRequest","message":"Message: {\"errors\":[{\"severity\":\"Error\",\"location\":{\"start\":9,\"end\":13},\"code\":\"SC1001\",\"message\":\"Syntax error, incorrect syntax near 'FORM'.\"}]}\r\nActivityId: 0, Microsoft.Azure.Documents.Common/2.14.0"}"#;
        let expected = "Syntax error, incorrect syntax near 'FORM'. (SC1001)";
        assert_eq!(message(syntax), (expected.into(), Some(9)));
        let emulator = r#"400: Cosmos DB returned HTTP 400: Unknown. Details: { "errors": [ { "code": 4001, "message": "It is too much." } ] }"#;
        assert_eq!(message(emulator), ("It is too much.".into(), None));
        assert_eq!(
            message("403: Details: Blocked by the firewall.\r\nActivityId: 0, x"),
            ("Blocked by the firewall.".into(), None)
        );
        assert_eq!(message("something"), ("something".into(), None));
    }

    #[test]
    fn a_wrong_certificate_is_not_a_wrong_address() {
        let error = unreachable("invalid peer certificate: UnknownIssuer");
        assert_eq!(error.kind, ErrorKind::Certificate);
        assert_eq!(unreachable("no route").kind, ErrorKind::Connect);
    }

    #[test]
    fn knows_a_key() {
        assert!(is_key("a2V5IQ=="));
        for text in ["", "a2V5IQ", "<your key>", "key!"] {
            assert!(!is_key(text), "{text}");
        }
    }
}
