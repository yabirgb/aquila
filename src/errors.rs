//! Defines Python exception types and maps internal RPC errors to them.

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use serde_json::Value;

create_exception!(aquila._native, AquilaWeb3Exception, PyException);
create_exception!(
    aquila._native,
    AquilaBadFunctionCallOutput,
    AquilaWeb3Exception
);
create_exception!(aquila._native, AquilaInvalidAddress, AquilaWeb3Exception);
create_exception!(
    aquila._native,
    AquilaTransactionNotFound,
    AquilaWeb3Exception
);
create_exception!(aquila._native, AquilaWeb3ValueError, AquilaWeb3Exception);

/// Represents transport and protocol level failures returned by RPC calls.
#[derive(thiserror::Error, Debug)]
pub(crate) enum RpcError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("rpc error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("invalid rpc response: {0}")]
    InvalidResponse(String),
}

/// Converts internal RPC errors into Aquila Python exception types.
pub(crate) fn map_rpc_error(error: RpcError) -> PyErr {
    match error {
        RpcError::Rpc { message, .. } if message.contains("invalid address") => {
            AquilaInvalidAddress::new_err(message)
        }
        RpcError::Rpc { message, .. }
            if message.contains("execution reverted") || message.contains("invalid opcode") =>
        {
            AquilaBadFunctionCallOutput::new_err(message)
        }
        RpcError::Transport(message) | RpcError::InvalidResponse(message) => {
            AquilaWeb3Exception::new_err(message)
        }
        RpcError::Rpc { message, data, .. } => {
            let detail = if let Some(data_value) = data {
                format!("{message}; data={data_value}")
            } else {
                message
            };
            AquilaWeb3Exception::new_err(detail)
        }
    }
}
