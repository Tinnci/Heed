//! Shared bounded stdio transport for all core entry points.
use crate::error::CoreError;
use serde_json::{Value, json};
use std::io::{self, Read, Write};

pub const MAX_FRAME: usize = 4 * 1024 * 1024;

pub fn application_response(id: Value, result: crate::application::Result<Value>) -> Value {
    match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err(error) => {
            let adapted = error
                .downcast_ref::<crate::execution::ExecutionError>()
                .map(|e| e.application_error());
            let typed = error.downcast_ref::<CoreError>().or(adapted.as_ref());
            json!({"jsonrpc":"2.0","id":id,"error":{
                "code":typed.map_or(-32603, CoreError::rpc_code),
                "message":typed.map_or_else(|| "Local database read failed.".into(), ToString::to_string),
                    "data":{"code":typed.map_or("LOCAL_READ_FAILED", CoreError::code),"retryable":matches!(typed, Some(CoreError::Busy)),
                    "suggested_action":typed.map_or("Check database integrity and the core version.", CoreError::suggested_action)}
            }})
        }
    }
}

pub fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame length out of range",
        ));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

pub fn write_response(output: &mut impl Write, response: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(response)?;
    if bytes.len() > MAX_FRAME {
        let error = CoreError::ResponseTooLarge;
        let mut bounded = json!({"jsonrpc":"2.0","id":response.get("id"),"error":{
            "code":-32000,"message":error.to_string(),"data":{"code":error.code(),
            "retryable":false,"suggested_action":error.suggested_action()}}});
        bytes = serde_json::to_vec(&bounded)?;
        // Even a maliciously long request ID cannot bypass the response budget.
        if bytes.len() > MAX_FRAME {
            bounded["id"] = Value::Null;
            bytes = serde_json::to_vec(&bounded)?;
        }
    }
    output.write_all(&(bytes.len() as u32).to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_reply_is_bounded_and_next_frame_remains_readable() {
        let mut wire = Vec::new();
        write_response(
            &mut wire,
            &json!({"jsonrpc":"2.0","id":17,"result":"x".repeat(MAX_FRAME)}),
        )
        .unwrap();
        write_response(&mut wire, &json!({"jsonrpc":"2.0","id":18,"result":true})).unwrap();
        let mut reader = wire.as_slice();
        let rejected: Value =
            serde_json::from_slice(&read_frame(&mut reader).unwrap().unwrap()).unwrap();
        assert_eq!(rejected["id"], 17);
        assert_eq!(rejected["error"]["data"]["code"], "RESPONSE_TOO_LARGE");
        let next: Value =
            serde_json::from_slice(&read_frame(&mut reader).unwrap().unwrap()).unwrap();
        assert_eq!(next["id"], 18);
        assert_eq!(next["result"], true);
        assert!(reader.is_empty());
    }
}
