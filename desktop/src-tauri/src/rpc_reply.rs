use serde::Serialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Serialize)]
pub struct ApplicationError {
    pub message: String,
    pub code: String,
    pub retryable: bool,
    pub suggested_action: String,
}
impl ApplicationError {
    pub fn transport(message: impl Into<String>) -> Self {
        Self { message: message.into(), code: "CORE_TRANSPORT_FAILED".into(), retryable: false,
            suggested_action: "Check the local core connection and inspect operation status before retrying a write.".into() }
    }
}
impl From<String> for ApplicationError {
    fn from(message: String) -> Self {
        Self::transport(message)
    }
}
impl From<&str> for ApplicationError {
    fn from(message: &str) -> Self {
        Self::transport(message)
    }
}

#[derive(Debug, PartialEq)]
pub enum ReplyError {
    Protocol(&'static str),
    Application(ApplicationError),
}

pub fn decode(reply: Value, id: u64) -> Result<Value, ReplyError> {
    let object = reply
        .as_object()
        .ok_or(ReplyError::Protocol("core reply is not an object"))?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(ReplyError::Protocol("core reply protocol mismatch"));
    }
    if object.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(ReplyError::Protocol("core reply ID mismatch"));
    }
    match (object.get("result"), object.get("error")) {
        (Some(result), None) => Ok(result.clone()),
        (None, Some(error)) => {
            let code = error.get("code").and_then(Value::as_i64);
            let message = error.get("message").and_then(Value::as_str);
            if code.is_none() || message.is_none() {
                return Err(ReplyError::Protocol("core reply error is malformed"));
            }
            let mut failure = ApplicationError {
                message: message.unwrap().to_owned(),
                code: "CORE_ERROR".into(),
                retryable: false,
                suggested_action: "Inspect the local operation before retrying.".into(),
            };
            if let Some(data) = error.get("data") {
                failure.code = data
                    .get("code")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or(ReplyError::Protocol("core error data is malformed"))?
                    .into();
                failure.retryable = data
                    .get("retryable")
                    .and_then(Value::as_bool)
                    .ok_or(ReplyError::Protocol("core error data is malformed"))?;
                failure.suggested_action = data
                    .get("suggested_action")
                    .and_then(Value::as_str)
                    .ok_or(ReplyError::Protocol("core error data is malformed"))?
                    .into();
            }
            Err(ReplyError::Application(failure))
        }
        _ => Err(ReplyError::Protocol(
            "core reply must contain exactly one result or error",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_cli_and_desktop_reply_acceptance_corpus() {
        let corpus: Value =
            serde_json::from_str(include_str!("../../../shared/rpc-reply-cases.json")).unwrap();
        for case in corpus["cases"].as_array().unwrap() {
            let decoded = decode(case["reply"].clone(), corpus["id"].as_u64().unwrap());
            match case["expected"].as_str().unwrap() {
                "result" => assert_eq!(decoded, Ok(case["result"].clone()), "{}", case["name"]),
                "application" => {
                    let Err(ReplyError::Application(error)) = decoded else {
                        panic!("{}", case["name"])
                    };
                    assert_eq!(error.code, case["code"].as_str().unwrap());
                    assert_eq!(error.retryable, case["retryable"].as_bool().unwrap());
                }
                "protocol" => assert!(
                    matches!(decoded, Err(ReplyError::Protocol(_))),
                    "{}",
                    case["name"]
                ),
                _ => panic!("unknown corpus expectation"),
            }
        }
    }

    #[test]
    fn preserves_success_including_null_and_business_errors() {
        assert_eq!(
            decode(json!({"jsonrpc":"2.0","id":7,"result":null}), 7),
            Ok(Value::Null)
        );
        assert_eq!(
            decode(
                json!({"jsonrpc":"2.0","id":7,"result":{"status":"pending"}}),
                7
            ),
            Ok(json!({"status":"pending"}))
        );
        assert_eq!(
            decode(
                json!({"jsonrpc":"2.0","id":7,"error":{"code":-32602,"message":"invalid params"}}),
                7
            ),
            Err(ReplyError::Application(ApplicationError {
                message: "invalid params".into(),
                code: "CORE_ERROR".into(),
                retryable: false,
                suggested_action: "Inspect the local operation before retrying.".into()
            }))
        );
    }

    #[test]
    fn preserves_typed_application_failures_without_treating_them_as_transport_failures() {
        let reply = serde_json::json!({"jsonrpc":"2.0","id":7,"error":{
            "code":-32602,"message":"different intent","data":{
                "code":"IDEMPOTENCY_CONFLICT","retryable":false,"suggested_action":"Read receipt."}}});
        let Err(ReplyError::Application(error)) = decode(reply, 7) else {
            panic!("lost application error")
        };
        assert_eq!(
            serde_json::to_value(error).unwrap(),
            serde_json::json!({
            "message":"different intent","code":"IDEMPOTENCY_CONFLICT",
            "retryable":false,"suggested_action":"Read receipt."})
        );
        assert!(matches!(
            decode(
                serde_json::json!({"jsonrpc":"2.0","id":7,
            "error":{"code":-1,"message":"bad","data":{"code":"CORE_BUSY"}}}),
                7
            ),
            Err(ReplyError::Protocol(_))
        ));
    }

    #[test]
    fn invalid_envelopes_are_fatal_not_application_errors() {
        for reply in [
            json!(null),
            json!([]),
            json!({"id":7,"result":null}),
            json!({"jsonrpc":"1.0","id":7,"result":null}),
            json!({"jsonrpc":"2.0","id":8,"result":null}),
            json!({"jsonrpc":"2.0","id":"7","result":null}),
            json!({"jsonrpc":"2.0","id":7}),
            json!({"jsonrpc":"2.0","id":7,"result":null,"error":null}),
            json!({"jsonrpc":"2.0","id":7,"error":null}),
            json!({"jsonrpc":"2.0","id":7,"error":{"message":"no code"}}),
            json!({"jsonrpc":"2.0","id":7,"error":{"code":1.5,"message":"fractional"}}),
            json!({"jsonrpc":"2.0","id":7,"error":{"code":-1,"message":false}}),
        ] {
            assert!(
                matches!(decode(reply.clone(), 7), Err(ReplyError::Protocol(_))),
                "{reply}"
            );
        }
    }
}
