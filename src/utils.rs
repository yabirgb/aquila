//! Provides shared data conversion helpers used by the Python API bindings.

use std::str::FromStr;

use alloy_dyn_abi::{DynSolType, DynSolValue};
use alloy_json_abi::Function as JsonFunction;
use alloy_primitives::{Address, B256, I256, U256};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::GILOnceCell;
use pyo3::types::{PyAny, PyBytes, PyDict, PyList, PySequence, PyTuple};
use serde_json::{Number, Value};

use crate::errors::{AquilaInvalidAddress, AquilaWeb3ValueError};

/// Converts a hex string into bytes while accepting optional 0x prefix.
pub(crate) fn decode_hex(data: &str) -> PyResult<Vec<u8>> {
    let normalized = data.strip_prefix("0x").unwrap_or(data);
    hex::decode(normalized)
        .map_err(|error| AquilaWeb3ValueError::new_err(format!("invalid hex payload: {error}")))
}

/// Encodes bytes as a 0x prefixed lowercase hex string.
pub(crate) fn to_hex_prefixed(data: &[u8]) -> String {
    format!("0x{}", hex::encode(data))
}

/// Converts a block number into JSON RPC quantity format.
pub(crate) fn to_quantity(value: u64) -> String {
    format!("0x{value:x}")
}

pub(crate) fn py_to_json(value: &PyAny) -> PyResult<Value> {
    if value.is_none() {
        return Ok(Value::Null);
    }

    if let Ok(v) = value.extract::<bool>() {
        return Ok(Value::Bool(v));
    }

    if let Ok(v) = value.extract::<i64>() {
        return Ok(Value::Number(Number::from(v)));
    }

    if let Ok(v) = value.extract::<u64>() {
        return Ok(Value::Number(Number::from(v)));
    }

    if let Ok(v) = value.extract::<f64>() {
        return Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| PyValueError::new_err("float is not representable in JSON"));
    }

    if let Ok(v) = value.extract::<String>() {
        return Ok(Value::String(v));
    }

    if let Ok(v) = value.extract::<&[u8]>() {
        return Ok(Value::String(to_hex_prefixed(v)));
    }

    if let Ok(dict) = value.downcast::<PyDict>() {
        let mut object = serde_json::Map::with_capacity(dict.len());
        for (key, val) in dict.iter() {
            let key = key.extract::<String>()?;
            object.insert(key, py_to_json(val)?);
        }
        return Ok(Value::Object(object));
    }

    if let Ok(seq) = value.downcast::<PySequence>() {
        let len = seq.len()?;
        let mut arr = Vec::with_capacity(len);
        for i in 0..len {
            arr.push(py_to_json(seq.get_item(i)?)?);
        }
        return Ok(Value::Array(arr));
    }

    Err(PyTypeError::new_err(
        "unsupported Python type for JSON conversion",
    ))
}

pub(crate) fn json_to_py(py: Python<'_>, value: &Value) -> PyResult<PyObject> {
    match value {
        Value::Null => Ok(py.None()),
        Value::Bool(v) => Ok(v.into_py(py)),
        Value::Number(n) => {
            if let Some(v) = n.as_i64() {
                Ok(v.into_py(py))
            } else if let Some(v) = n.as_u64() {
                Ok(v.into_py(py))
            } else if let Some(v) = n.as_f64() {
                Ok(v.into_py(py))
            } else {
                Ok(n.to_string().into_py(py))
            }
        }
        Value::String(v) => Ok(v.clone().into_py(py)),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_py(py, item)?);
            }
            Ok(PyList::new(py, out).into_py(py))
        }
        Value::Object(obj) => {
            let out = PyDict::new(py);
            for (k, v) in obj {
                out.set_item(k, json_to_py(py, v)?)?;
            }
            Ok(out.into_py(py))
        }
    }
}

fn decimal_str_to_pyint(py: Python<'_>, value: String) -> PyResult<PyObject> {
    pyint_from_str(py, &value, 10)
}

pub(crate) fn quantity_to_pyint(py: Python<'_>, value: &str) -> PyResult<PyObject> {
    if value.starts_with("0x") || value.starts_with("0X") {
        pyint_from_str(py, value, 16)
    } else {
        pyint_from_str(py, value, 10)
    }
}

fn pyint_from_str(py: Python<'_>, value: &str, base: i32) -> PyResult<PyObject> {
    static PY_INT_TYPE: GILOnceCell<Py<PyAny>> = GILOnceCell::new();
    let int_type = PY_INT_TYPE.get_or_try_init(py, || {
        let builtins = py.import("builtins")?;
        Ok::<Py<PyAny>, PyErr>(builtins.getattr("int")?.into_py(py))
    })?;

    if base == 10 {
        Ok(int_type.as_ref(py).call1((value,))?.into_py(py))
    } else {
        Ok(int_type.as_ref(py).call1((value, base))?.into_py(py))
    }
}

pub(crate) fn normalize_address(address: &str) -> PyResult<String> {
    let parsed = Address::from_str(address)
        .map_err(|error| AquilaInvalidAddress::new_err(format!("invalid address: {error}")))?;
    Ok(parsed.to_checksum(None))
}

pub(crate) fn normalize_hash(tx_hash: &PyAny) -> PyResult<String> {
    if let Ok(hash) = tx_hash.extract::<String>() {
        return Ok(hash);
    }
    if let Ok(bytes) = tx_hash.extract::<&[u8]>() {
        return Ok(to_hex_prefixed(bytes));
    }

    Err(PyTypeError::new_err(
        "tx_hash must be bytes or 0x-prefixed str",
    ))
}

pub(crate) fn block_identifier_to_json(block_identifier: Option<&PyAny>) -> PyResult<Value> {
    let Some(value) = block_identifier else {
        return Ok(Value::String("latest".to_owned()));
    };

    if let Ok(v) = value.extract::<u64>() {
        return Ok(Value::String(to_quantity(v)));
    }
    if let Ok(v) = value.extract::<String>() {
        return Ok(Value::String(v));
    }

    Err(PyTypeError::new_err("block_identifier must be int or str"))
}

pub(crate) fn find_matching_function_abi<'a>(
    abi: &'a [Value],
    method_name: &str,
    args_len: usize,
) -> Option<&'a Value> {
    let mut fallback = None;
    for entry in abi {
        if entry.get("type").and_then(Value::as_str) != Some("function") {
            continue;
        }
        if entry.get("name").and_then(Value::as_str) != Some(method_name) {
            continue;
        }

        if fallback.is_none() {
            fallback = Some(entry);
        }

        let input_len = entry
            .get("inputs")
            .and_then(Value::as_array)
            .map(|inputs| inputs.len())
            .unwrap_or(0);
        if input_len == args_len {
            return Some(entry);
        }
    }

    fallback
}

pub(crate) fn function_from_abi_value(value: &Value) -> PyResult<JsonFunction> {
    serde_json::from_value::<JsonFunction>(value.clone()).map_err(|error| {
        AquilaWeb3ValueError::new_err(format!("invalid function ABI entry: {error}"))
    })
}

fn parse_u256_from_any(value: &PyAny) -> PyResult<U256> {
    let text = value.str()?.to_str()?.trim().to_owned();

    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        U256::from_str_radix(hex, 16)
            .map_err(|error| AquilaWeb3ValueError::new_err(format!("invalid uint value: {error}")))
    } else {
        U256::from_str_radix(&text, 10)
            .map_err(|error| AquilaWeb3ValueError::new_err(format!("invalid uint value: {error}")))
    }
}

fn parse_i256_from_any(value: &PyAny) -> PyResult<I256> {
    let text = value.str()?.to_str()?.trim().to_owned();
    if text.contains("0x") || text.contains("0X") {
        I256::from_hex_str(&text)
            .map_err(|error| AquilaWeb3ValueError::new_err(format!("invalid int value: {error}")))
    } else {
        I256::from_dec_str(&text)
            .map_err(|error| AquilaWeb3ValueError::new_err(format!("invalid int value: {error}")))
    }
}

fn py_to_dyn_value(value: &PyAny, ty: &DynSolType) -> PyResult<DynSolValue> {
    match ty {
        DynSolType::Bool => Ok(DynSolValue::Bool(value.extract::<bool>()?)),
        DynSolType::Address => {
            let s = value.extract::<String>()?;
            let address = Address::from_str(&s).map_err(|error| {
                AquilaInvalidAddress::new_err(format!("invalid address: {error}"))
            })?;
            Ok(DynSolValue::Address(address))
        }
        DynSolType::Uint(bits) => Ok(DynSolValue::Uint(parse_u256_from_any(value)?, *bits)),
        DynSolType::Int(bits) => Ok(DynSolValue::Int(parse_i256_from_any(value)?, *bits)),
        DynSolType::String => Ok(DynSolValue::String(value.extract::<String>()?)),
        DynSolType::Bytes => {
            if let Ok(raw) = value.extract::<&[u8]>() {
                return Ok(DynSolValue::Bytes(raw.to_vec()));
            }
            let s = value.extract::<String>()?;
            Ok(DynSolValue::Bytes(decode_hex(&s)?))
        }
        DynSolType::FixedBytes(size) => {
            let payload = if let Ok(raw) = value.extract::<&[u8]>() {
                raw.to_vec()
            } else {
                decode_hex(&value.extract::<String>()?)?
            };

            if payload.len() != *size {
                return Err(AquilaWeb3ValueError::new_err(format!(
                    "fixed bytes size mismatch: expected {size}, got {}",
                    payload.len(),
                )));
            }

            let mut word = [0u8; 32];
            word[..*size].copy_from_slice(&payload);
            Ok(DynSolValue::FixedBytes(B256::from(word), *size))
        }
        DynSolType::Array(inner) => {
            let seq = value.downcast::<PySequence>()?;
            let mut values = Vec::with_capacity(seq.len()?);
            for i in 0..seq.len()? {
                values.push(py_to_dyn_value(seq.get_item(i)?, inner)?);
            }
            Ok(DynSolValue::Array(values))
        }
        DynSolType::FixedArray(inner, expected_len) => {
            let seq = value.downcast::<PySequence>()?;
            let len = seq.len()?;
            if len != *expected_len {
                return Err(AquilaWeb3ValueError::new_err(format!(
                    "fixed array length mismatch: expected {expected_len}, got {len}",
                )));
            }

            let mut values = Vec::with_capacity(len);
            for i in 0..len {
                values.push(py_to_dyn_value(seq.get_item(i)?, inner)?);
            }
            Ok(DynSolValue::FixedArray(values))
        }
        DynSolType::Tuple(types) => {
            let seq = value.downcast::<PySequence>()?;
            let len = seq.len()?;
            if len != types.len() {
                return Err(AquilaWeb3ValueError::new_err(format!(
                    "tuple length mismatch: expected {}, got {len}",
                    types.len(),
                )));
            }

            let mut values = Vec::with_capacity(types.len());
            for (idx, inner_type) in types.iter().enumerate() {
                values.push(py_to_dyn_value(seq.get_item(idx)?, inner_type)?);
            }
            Ok(DynSolValue::Tuple(values))
        }
        _ => {
            let literal = value.str()?.to_str()?.to_owned();
            ty.coerce_str(&literal).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!(
                    "failed to coerce value {literal:?}: {error}"
                ))
            })
        }
    }
}

pub(crate) fn py_to_dyn_values(values: &PyAny, types: &[DynSolType]) -> PyResult<Vec<DynSolValue>> {
    let seq = values.downcast::<PySequence>()?;
    let len = seq.len()?;
    if len != types.len() {
        return Err(AquilaWeb3ValueError::new_err(format!(
            "value count mismatch: expected {}, got {len}",
            types.len(),
        )));
    }

    let mut out = Vec::with_capacity(types.len());
    for (idx, ty) in types.iter().enumerate() {
        out.push(py_to_dyn_value(seq.get_item(idx)?, ty)?);
    }
    Ok(out)
}

pub(crate) fn dyn_to_py(py: Python<'_>, value: &DynSolValue) -> PyResult<PyObject> {
    match value {
        DynSolValue::Bool(v) => Ok(v.into_py(py)),
        DynSolValue::Int(v, _) => decimal_str_to_pyint(py, v.to_string()),
        DynSolValue::Uint(v, _) => decimal_str_to_pyint(py, v.to_string()),
        DynSolValue::Address(v) => Ok(v.to_checksum(None).into_py(py)),
        DynSolValue::FixedBytes(word, size) => {
            Ok(PyBytes::new(py, &word.as_slice()[..*size]).into_py(py))
        }
        DynSolValue::Bytes(v) => Ok(PyBytes::new(py, v).into_py(py)),
        DynSolValue::String(v) => Ok(v.clone().into_py(py)),
        DynSolValue::Array(values) | DynSolValue::FixedArray(values) => {
            let mut out = Vec::with_capacity(values.len());
            for val in values {
                out.push(dyn_to_py(py, val)?);
            }
            Ok(PyList::new(py, out).into_py(py))
        }
        DynSolValue::Tuple(values) => {
            let mut out = Vec::with_capacity(values.len());
            for val in values {
                out.push(dyn_to_py(py, val)?);
            }
            Ok(PyTuple::new(py, out).into_py(py))
        }
        _ => Err(AquilaWeb3ValueError::new_err("unsupported ABI value kind")),
    }
}

pub(crate) fn function_input_types(function: &JsonFunction) -> PyResult<Vec<DynSolType>> {
    function
        .inputs
        .iter()
        .map(|param| {
            let ty = param.selector_type().to_string();
            DynSolType::parse(&ty).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("invalid input type {ty:?}: {error}"))
            })
        })
        .collect()
}

pub(crate) fn function_output_types(function: &JsonFunction) -> PyResult<Vec<DynSolType>> {
    function
        .outputs
        .iter()
        .map(|param| {
            let ty = param.selector_type().to_string();
            DynSolType::parse(&ty).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("invalid output type {ty:?}: {error}"))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decode_hex_accepts_prefixed_and_unprefixed() {
        let prefixed = decode_hex("0xdeadbeef").expect("prefixed hex should decode");
        let unprefixed = decode_hex("deadbeef").expect("unprefixed hex should decode");
        assert_eq!(prefixed, unprefixed);
        assert_eq!(prefixed, vec![0xde, 0xad, 0xbe, 0xef]);
    }

    #[test]
    fn to_quantity_formats_as_rpc_hex() {
        assert_eq!(to_quantity(0), "0x0");
        assert_eq!(to_quantity(15), "0xf");
        assert_eq!(to_quantity(16), "0x10");
    }

    #[test]
    fn normalize_address_returns_checksum() {
        let raw = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48";
        let normalized = normalize_address(raw).expect("address should normalize");
        assert_eq!(normalized, "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48");
    }

    #[test]
    fn find_matching_function_prefers_correct_arity() {
        let abi = vec![
            json!({
                "type": "function",
                "name": "transfer",
                "inputs": [
                    {"name": "to", "type": "address"},
                    {"name": "value", "type": "uint256"}
                ],
                "outputs": [{"name": "", "type": "bool"}]
            }),
            json!({
                "type": "function",
                "name": "transfer",
                "inputs": [
                    {"name": "to", "type": "address"}
                ],
                "outputs": [{"name": "", "type": "bool"}]
            }),
        ];

        let selected = find_matching_function_abi(&abi, "transfer", 1).expect("should match");
        let input_count = selected
            .get("inputs")
            .and_then(Value::as_array)
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(input_count, 1);
    }

    #[test]
    fn quantity_to_pyint_handles_hex_and_decimal() {
        Python::with_gil(|py| {
            let from_hex = quantity_to_pyint(py, "0xff").expect("hex conversion should work");
            let from_decimal =
                quantity_to_pyint(py, "255").expect("decimal conversion should work");

            assert_eq!(
                from_hex
                    .as_ref(py)
                    .extract::<u64>()
                    .expect("hex int extract"),
                255
            );
            assert_eq!(
                from_decimal
                    .as_ref(py)
                    .extract::<u64>()
                    .expect("decimal int extract"),
                255
            );
        });
    }
}
