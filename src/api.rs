//! Contains PyO3 classes and module functions exposed to Python.

use std::str::FromStr;
use std::time::Duration;

use alloy_dyn_abi::{DynSolType, DynSolValue, FunctionExt, JsonAbiExt};
use alloy_json_abi::Function as JsonFunction;
use alloy_primitives::keccak256;
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBytes, PyDict, PyList, PySequence, PyTuple};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};

use crate::errors::{
    map_rpc_error, AquilaBadFunctionCallOutput, AquilaInvalidAddress, AquilaTransactionNotFound,
    AquilaWeb3Exception, AquilaWeb3ValueError, RpcError,
};
use crate::utils::{
    block_identifier_to_json, decode_hex, dyn_to_py, find_matching_function_abi,
    function_from_abi_value, function_input_types, function_output_types, json_to_py,
    normalize_address, normalize_hash, py_to_dyn_values, py_to_json, quantity_to_pyint,
    to_hex_prefixed, to_quantity,
};

/// Holds immutable contract metadata reused across bound contract objects.
#[derive(Clone)]
struct ContractCore {
    provider: PyAquilaHttpProvider,
    address: String,
    abi: Vec<Value>,
}
#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
/// Owns the HTTP client used for JSON RPC calls.
struct PyAquilaHttpProvider {
    endpoint_uri: String,
    client: Client,
}

impl PyAquilaHttpProvider {
    fn call_rpc(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });

        let response = self
            .client
            .post(&self.endpoint_uri)
            .json(&payload)
            .send()
            .map_err(|error| RpcError::Transport(error.to_string()))?;

        let status = response.status();
        let body_bytes = response
            .bytes()
            .map_err(|error| RpcError::InvalidResponse(error.to_string()))?;
        let body = serde_json::from_slice::<Value>(&body_bytes).map_err(|error| {
            let preview = String::from_utf8_lossy(&body_bytes);
            let preview: String = preview.chars().take(240).collect();
            RpcError::InvalidResponse(format!(
                "error decoding response body (status {}): {}; body preview: {}",
                status, error, preview
            ))
        })?;

        if let Some(error) = body.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(-1);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown rpc error")
                .to_owned();
            let data = error.get("data").cloned();
            return Err(RpcError::Rpc {
                code,
                message,
                data,
            });
        }

        body.get("result").cloned().ok_or_else(|| {
            RpcError::InvalidResponse(format!(
                "missing result field (status {}), body: {}",
                status, body
            ))
        })
    }

    fn call_batch_rpc(&self, requests: &[(String, Value)]) -> Result<Vec<Value>, RpcError> {
        let mut payload = Vec::with_capacity(requests.len());
        for (idx, (method, params)) in requests.iter().enumerate() {
            payload.push(json!({
                "jsonrpc": "2.0",
                "id": idx,
                "method": method,
                "params": params,
            }));
        }

        let response = self
            .client
            .post(&self.endpoint_uri)
            .json(&payload)
            .send()
            .map_err(|error| RpcError::Transport(error.to_string()))?;

        let status = response.status();
        let body_bytes = response
            .bytes()
            .map_err(|error| RpcError::InvalidResponse(error.to_string()))?;
        let body = serde_json::from_slice::<Value>(&body_bytes).map_err(|error| {
            let preview = String::from_utf8_lossy(&body_bytes);
            let preview: String = preview.chars().take(240).collect();
            RpcError::InvalidResponse(format!(
                "error decoding batch response body (status {}): {}; body preview: {}",
                status, error, preview
            ))
        })?;

        let entries = body.as_array().ok_or_else(|| {
            RpcError::InvalidResponse(format!(
                "batch response must be an array (status {}), body: {}",
                status, body
            ))
        })?;

        let mut ordered: Vec<Option<Value>> = vec![None; requests.len()];

        for entry in entries {
            if let Some(error) = entry.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(-1);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown rpc error")
                    .to_owned();
                let data = error.get("data").cloned();
                return Err(RpcError::Rpc {
                    code,
                    message,
                    data,
                });
            }

            let id = entry.get("id").and_then(Value::as_u64).ok_or_else(|| {
                RpcError::InvalidResponse("batch response item missing numeric id".to_owned())
            })? as usize;
            if id >= requests.len() {
                return Err(RpcError::InvalidResponse(format!(
                    "batch response id out of range: {id}",
                )));
            }

            let result = entry.get("result").cloned().ok_or_else(|| {
                RpcError::InvalidResponse("batch response item missing result".to_owned())
            })?;
            ordered[id] = Some(result);
        }

        let mut out = Vec::with_capacity(requests.len());
        for (idx, value) in ordered.into_iter().enumerate() {
            let value = value.ok_or_else(|| {
                RpcError::InvalidResponse(format!("batch response missing item for id {idx}"))
            })?;
            out.push(value);
        }

        Ok(out)
    }
}

#[pymethods]
impl PyAquilaHttpProvider {
    #[new]
    #[pyo3(signature=(endpoint_uri, request_kwargs=None))]
    fn new(endpoint_uri: String, request_kwargs: Option<&PyDict>) -> PyResult<Self> {
        let mut timeout_seconds: Option<f64> = None;
        let mut headers = HeaderMap::new();

        if let Some(kwargs) = request_kwargs {
            if let Ok(Some(timeout)) = kwargs.get_item("timeout") {
                if let Ok(seconds) = timeout.extract::<f64>() {
                    timeout_seconds = Some(seconds);
                }
            }

            if let Ok(Some(raw_headers)) = kwargs.get_item("headers") {
                let dict = raw_headers.downcast::<PyDict>()?;
                for (k, v) in dict.iter() {
                    let key = k.extract::<String>()?;
                    let value = v.extract::<String>()?;
                    let key = HeaderName::from_str(&key).map_err(|error| {
                        AquilaWeb3ValueError::new_err(format!("invalid header name: {error}"))
                    })?;
                    let value = HeaderValue::from_str(&value).map_err(|error| {
                        AquilaWeb3ValueError::new_err(format!("invalid header value: {error}"))
                    })?;
                    headers.insert(key, value);
                }
            }
        }

        let mut builder = Client::builder().default_headers(headers);
        if let Some(seconds) = timeout_seconds {
            builder = builder.timeout(Duration::from_secs_f64(seconds));
        }

        let client = builder.build().map_err(|error| {
            AquilaWeb3Exception::new_err(format!("failed to build client: {error}"))
        })?;

        Ok(Self {
            endpoint_uri,
            client,
        })
    }

    #[getter]
    fn endpoint_uri(&self) -> String {
        self.endpoint_uri.clone()
    }

    fn make_request(&self, py: Python<'_>, method: &str, params: &PyAny) -> PyResult<PyObject> {
        let result = self
            .call_rpc(method, py_to_json(params)?)
            .map_err(map_rpc_error)?;
        json_to_py(py, &result)
    }

    fn make_batch_request(&self, py: Python<'_>, requests: &PyAny) -> PyResult<PyObject> {
        let sequence = requests.downcast::<PySequence>()?;
        let mut parsed_requests = Vec::with_capacity(sequence.len()?);
        for idx in 0..sequence.len()? {
            let item = sequence.get_item(idx)?;
            let item_sequence = item.downcast::<PySequence>()?;
            if item_sequence.len()? != 2 {
                return Err(PyTypeError::new_err(
                    "each batch request item must be a (method, params) pair",
                ));
            }

            let method = item_sequence.get_item(0)?.extract::<String>()?;
            let params = py_to_json(item_sequence.get_item(1)?)?;
            parsed_requests.push((method, params));
        }

        let results = self
            .call_batch_rpc(&parsed_requests)
            .map_err(map_rpc_error)?;
        let mut out = Vec::with_capacity(results.len());
        for result in &results {
            out.push(json_to_py(py, result)?);
        }
        Ok(PyList::new(py, out).into_py(py))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaManager {
    provider: PyAquilaHttpProvider,
}

#[pymethods]
impl PyAquilaManager {
    #[getter]
    fn provider(&self) -> PyAquilaHttpProvider {
        self.provider.clone()
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaNet {
    provider: PyAquilaHttpProvider,
}

#[pymethods]
impl PyAquilaNet {
    #[getter]
    fn version(&self) -> PyResult<String> {
        let result = self
            .provider
            .call_rpc("net_version", Value::Array(Vec::new()))
            .map_err(map_rpc_error)?;
        result
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| AquilaWeb3Exception::new_err("net_version did not return a string"))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaHexBytes {
    data: Vec<u8>,
}

#[pymethods]
impl PyAquilaHexBytes {
    #[new]
    fn new(data: &PyAny) -> PyResult<Self> {
        if let Ok(raw) = data.extract::<&[u8]>() {
            return Ok(Self { data: raw.to_vec() });
        }
        if let Ok(raw) = data.extract::<String>() {
            return Ok(Self {
                data: decode_hex(&raw)?,
            });
        }

        Err(PyTypeError::new_err(
            "AquilaHexBytes requires bytes or hex string",
        ))
    }

    fn to_0x_hex(&self) -> String {
        to_hex_prefixed(&self.data)
    }

    fn hex(&self) -> String {
        hex::encode(&self.data)
    }

    fn __bytes__<'p>(&self, py: Python<'p>) -> &'p PyBytes {
        PyBytes::new(py, &self.data)
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
/// Exposes Ethereum JSON RPC endpoints.
struct PyAquilaEth {
    provider: PyAquilaHttpProvider,
}

#[pymethods]
impl PyAquilaEth {
    #[getter]
    fn block_number(&self, py: Python<'_>) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc("eth_blockNumber", Value::Array(Vec::new()))
            .map_err(map_rpc_error)?;
        let value = result.as_str().ok_or_else(|| {
            AquilaWeb3Exception::new_err("eth_blockNumber did not return a string")
        })?;
        quantity_to_pyint(py, value)
    }

    #[pyo3(signature=(account, block_identifier=None))]
    fn get_balance(
        &self,
        py: Python<'_>,
        account: &str,
        block_identifier: Option<&PyAny>,
    ) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getBalance",
                Value::Array(vec![
                    Value::String(normalize_address(account)?),
                    block_identifier_to_json(block_identifier)?,
                ]),
            )
            .map_err(map_rpc_error)?;
        let value = result.as_str().ok_or_else(|| {
            AquilaWeb3Exception::new_err("eth_getBalance did not return a string")
        })?;
        quantity_to_pyint(py, value)
    }

    fn get_block(&self, py: Python<'_>, block_number: u64) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getBlockByNumber",
                Value::Array(vec![
                    Value::String(to_quantity(block_number)),
                    Value::Bool(true),
                ]),
            )
            .map_err(map_rpc_error)?;
        json_to_py(py, &result)
    }

    fn get_code(&self, account: &str) -> PyResult<PyAquilaHexBytes> {
        let result = self
            .provider
            .call_rpc(
                "eth_getCode",
                Value::Array(vec![
                    Value::String(normalize_address(account)?),
                    Value::String("latest".to_owned()),
                ]),
            )
            .map_err(map_rpc_error)?;
        let code = result
            .as_str()
            .ok_or_else(|| AquilaWeb3Exception::new_err("eth_getCode did not return a string"))?;
        Ok(PyAquilaHexBytes {
            data: decode_hex(code)?,
        })
    }

    fn get_logs(&self, py: Python<'_>, filter_params: &PyAny) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getLogs",
                Value::Array(vec![py_to_json(filter_params)?]),
            )
            .map_err(map_rpc_error)?;
        json_to_py(py, &result)
    }

    fn get_transaction(&self, py: Python<'_>, tx_hash: &PyAny) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getTransactionByHash",
                Value::Array(vec![Value::String(normalize_hash(tx_hash)?)]),
            )
            .map_err(map_rpc_error)?;
        json_to_py(py, &result)
    }

    fn get_transaction_receipt(&self, py: Python<'_>, tx_hash: &PyAny) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getTransactionReceipt",
                Value::Array(vec![Value::String(normalize_hash(tx_hash)?)]),
            )
            .map_err(map_rpc_error)?;
        json_to_py(py, &result)
    }

    fn get_transaction_count(&self, py: Python<'_>, account: &str) -> PyResult<PyObject> {
        let result = self
            .provider
            .call_rpc(
                "eth_getTransactionCount",
                Value::Array(vec![
                    Value::String(normalize_address(account)?),
                    Value::String("latest".to_owned()),
                ]),
            )
            .map_err(map_rpc_error)?;
        let value = result.as_str().ok_or_else(|| {
            AquilaWeb3Exception::new_err("eth_getTransactionCount did not return a string")
        })?;
        quantity_to_pyint(py, value)
    }

    fn contract(&self, _py: Python<'_>, address: &str, abi: &PyAny) -> PyResult<PyAquilaContract> {
        let abi_json = py_to_json(abi)?;
        let abi_entries = abi_json
            .as_array()
            .cloned()
            .ok_or_else(|| AquilaWeb3ValueError::new_err("abi must be a list"))?;

        Ok(PyAquilaContract {
            core: ContractCore {
                provider: self.provider.clone(),
                address: normalize_address(address)?,
                abi: abi_entries,
            },
        })
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaCodec;

#[pymethods]
impl PyAquilaCodec {
    #[new]
    fn new() -> Self {
        Self
    }

    fn decode(&self, py: Python<'_>, output_types: &PyAny, data: &[u8]) -> PyResult<PyObject> {
        let type_names = output_types.extract::<Vec<String>>()?;
        let mut parsed_types = Vec::with_capacity(type_names.len());
        for type_name in type_names {
            parsed_types.push(DynSolType::parse(&type_name).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("invalid type {type_name:?}: {error}"))
            })?);
        }

        let decoded = DynSolType::Tuple(parsed_types)
            .abi_decode_params(data)
            .map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("ABI decode failed: {error}"))
            })?;

        let DynSolValue::Tuple(values) = decoded else {
            return Err(AquilaWeb3ValueError::new_err(
                "decoded ABI payload was not a tuple",
            ));
        };

        let mut out = Vec::with_capacity(values.len());
        for value in &values {
            out.push(dyn_to_py(py, value)?);
        }
        Ok(PyTuple::new(py, out).into_py(py))
    }

    fn encode(&self, py: Python<'_>, input_types: &PyAny, values: &PyAny) -> PyResult<PyObject> {
        let type_names = input_types.extract::<Vec<String>>()?;
        let mut parsed_types = Vec::with_capacity(type_names.len());
        for type_name in type_names {
            parsed_types.push(DynSolType::parse(&type_name).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("invalid type {type_name:?}: {error}"))
            })?);
        }

        let encoded_values = py_to_dyn_values(values, &parsed_types)?;
        let encoded = DynSolValue::Tuple(encoded_values).abi_encode_params();
        Ok(PyBytes::new(py, &encoded).into_py(py))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
/// Represents a deployed contract with ABI metadata.
struct PyAquilaContract {
    core: ContractCore,
}

#[pymethods]
impl PyAquilaContract {
    #[getter]
    fn address(&self) -> String {
        self.core.address.clone()
    }

    #[pyo3(signature=(method_name, args=None))]
    fn encode_abi(
        &self,
        py: Python<'_>,
        method_name: &str,
        args: Option<&PyAny>,
    ) -> PyResult<String> {
        let args_len = if let Some(value) = args {
            value.downcast::<PySequence>()?.len()?
        } else {
            0
        };

        let fn_abi =
            find_matching_function_abi(&self.core.abi, method_name, args_len).ok_or_else(|| {
                AquilaWeb3ValueError::new_err(format!("function {method_name} not found"))
            })?;
        let function = function_from_abi_value(fn_abi)?;
        let input_types = function_input_types(&function)?;

        let empty = PyTuple::empty(py);
        let args_any = args.unwrap_or(empty.as_ref());
        let encoded_values = py_to_dyn_values(args_any, &input_types)?;

        let payload = function
            .abi_encode_input(&encoded_values)
            .map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("ABI encode failed: {error}"))
            })?;
        Ok(to_hex_prefixed(&payload))
    }

    #[pyo3(signature=(block_identifier=None))]
    fn caller(&self, block_identifier: Option<&PyAny>) -> PyResult<PyAquilaContractCaller> {
        Ok(PyAquilaContractCaller {
            core: self.core.clone(),
            block_identifier: block_identifier_to_json(block_identifier)?,
        })
    }

    #[getter]
    fn functions(&self) -> PyAquilaContractFunctions {
        PyAquilaContractFunctions {
            core: self.core.clone(),
        }
    }

    #[pyo3(signature=(method_name, args=None))]
    fn _find_matching_fn_abi(
        &self,
        py: Python<'_>,
        method_name: &str,
        args: Option<&PyAny>,
    ) -> PyResult<PyObject> {
        let args_len = if let Some(value) = args {
            value.downcast::<PySequence>()?.len()?
        } else {
            0
        };

        let fn_abi =
            find_matching_function_abi(&self.core.abi, method_name, args_len).ok_or_else(|| {
                AquilaWeb3ValueError::new_err(format!("function {method_name} not found"))
            })?;
        json_to_py(py, fn_abi)
    }

    fn decode_function_input(
        &self,
        py: Python<'_>,
        input_data: &PyAny,
    ) -> PyResult<(PyAquilaContractFunctionCall, PyObject)> {
        let payload = if let Ok(v) = input_data.extract::<String>() {
            decode_hex(&v)?
        } else if let Ok(v) = input_data.extract::<&[u8]>() {
            v.to_vec()
        } else {
            return Err(PyTypeError::new_err(
                "input_data must be bytes or hex string",
            ));
        };

        if payload.len() < 4 {
            return Err(AquilaWeb3ValueError::new_err(
                "function input data must contain 4-byte selector",
            ));
        }

        let selector = &payload[..4];
        let args_data = &payload[4..];

        let mut matched: Option<(JsonFunction, Value)> = None;
        for entry in &self.core.abi {
            if entry.get("type").and_then(Value::as_str) != Some("function") {
                continue;
            }
            let function = match function_from_abi_value(entry) {
                Ok(function) => function,
                Err(_) => continue,
            };
            if function.selector().as_slice() == selector {
                matched = Some((function, entry.clone()));
                break;
            }
        }

        let Some((function, fn_abi_value)) = matched else {
            return Err(AquilaWeb3ValueError::new_err(
                "function selector not found in ABI",
            ));
        };

        let decoded_values = function.abi_decode_input(args_data).map_err(|error| {
            AquilaWeb3ValueError::new_err(format!("ABI decode failed: {error}"))
        })?;

        let kwargs = PyDict::new(py);
        if let Some(inputs) = fn_abi_value.get("inputs").and_then(Value::as_array) {
            for (idx, input) in inputs.iter().enumerate() {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                if let Some(value) = decoded_values.get(idx) {
                    kwargs.set_item(name, dyn_to_py(py, value)?)?;
                }
            }
        }

        let call = PyAquilaContractFunctionCall {
            core: self.core.clone(),
            method_name: function.name.clone(),
            args_values: decoded_values,
        };

        Ok((call, kwargs.into_py(py)))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaContractCaller {
    core: ContractCore,
    block_identifier: Value,
}

#[pymethods]
impl PyAquilaContractCaller {
    #[pyo3(signature=(method_name, args=None))]
    fn call_function(
        &self,
        py: Python<'_>,
        method_name: &str,
        args: Option<&PyAny>,
    ) -> PyResult<PyObject> {
        let contract = PyAquilaContract {
            core: self.core.clone(),
        };
        let call_data = contract.encode_abi(py, method_name, args)?;

        let tx = json!({
            "to": self.core.address,
            "data": call_data,
        });

        let result = self
            .core
            .provider
            .call_rpc(
                "eth_call",
                Value::Array(vec![tx, self.block_identifier.clone()]),
            )
            .map_err(map_rpc_error)?;

        let output_hex = result.as_str().ok_or_else(|| {
            AquilaBadFunctionCallOutput::new_err("eth_call did not return a hex string")
        })?;
        let output_bytes = decode_hex(output_hex)?;

        let args_len = if let Some(value) = args {
            value.downcast::<PySequence>()?.len()?
        } else {
            0
        };

        let fn_abi =
            find_matching_function_abi(&self.core.abi, method_name, args_len).ok_or_else(|| {
                AquilaWeb3ValueError::new_err(format!("function {method_name} not found"))
            })?;
        let function = function_from_abi_value(fn_abi)?;
        let output_types = function_output_types(&function)?;
        if output_types.is_empty() {
            return Ok(py.None());
        }

        let decoded = function.abi_decode_output(&output_bytes).map_err(|error| {
            AquilaBadFunctionCallOutput::new_err(format!("ABI decode failed: {error}"))
        })?;

        if decoded.len() == 1 {
            return dyn_to_py(py, &decoded[0]);
        }

        let mut out = Vec::with_capacity(decoded.len());
        for val in &decoded {
            out.push(dyn_to_py(py, val)?);
        }
        Ok(PyTuple::new(py, out).into_py(py))
    }

    fn __getattr__(&self, py: Python<'_>, method_name: &str) -> PyResult<PyObject> {
        let call = PyAquilaCallableMethod {
            caller: self.clone(),
            method_name: method_name.to_owned(),
        };
        Py::new(py, call).map(|obj| obj.into_py(py))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaCallableMethod {
    caller: PyAquilaContractCaller,
    method_name: String,
}

#[pymethods]
impl PyAquilaCallableMethod {
    #[pyo3(signature=(*args))]
    fn __call__(&self, py: Python<'_>, args: &PyTuple) -> PyResult<PyObject> {
        self.caller
            .call_function(py, &self.method_name, Some(args.as_ref()))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaContractFunctions {
    core: ContractCore,
}

#[pymethods]
impl PyAquilaContractFunctions {
    #[pyo3(signature=(method_name, args=None))]
    fn prepare_call(
        &self,
        py: Python<'_>,
        method_name: &str,
        args: Option<&PyAny>,
    ) -> PyResult<PyAquilaContractFunctionCall> {
        let args_len = if let Some(value) = args {
            value.downcast::<PySequence>()?.len()?
        } else {
            0
        };

        let fn_abi =
            find_matching_function_abi(&self.core.abi, method_name, args_len).ok_or_else(|| {
                AquilaWeb3ValueError::new_err(format!("function {method_name} not found"))
            })?;
        let function = function_from_abi_value(fn_abi)?;
        let input_types = function_input_types(&function)?;

        let empty = PyTuple::empty(py);
        let args_any = args.unwrap_or(empty.as_ref());
        let args_values = py_to_dyn_values(args_any, &input_types)?;

        Ok(PyAquilaContractFunctionCall {
            core: self.core.clone(),
            method_name: method_name.to_owned(),
            args_values,
        })
    }

    fn __getattr__(&self, py: Python<'_>, method_name: &str) -> PyResult<PyObject> {
        let call = PyAquilaPreparedMethod {
            functions: self.clone(),
            method_name: method_name.to_owned(),
        };
        Py::new(py, call).map(|obj| obj.into_py(py))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaPreparedMethod {
    functions: PyAquilaContractFunctions,
    method_name: String,
}

#[pymethods]
impl PyAquilaPreparedMethod {
    #[pyo3(signature=(*args))]
    fn __call__(&self, py: Python<'_>, args: &PyTuple) -> PyResult<PyAquilaContractFunctionCall> {
        self.functions
            .prepare_call(py, &self.method_name, Some(args.as_ref()))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
struct PyAquilaContractFunctionCall {
    core: ContractCore,
    method_name: String,
    args_values: Vec<DynSolValue>,
}

#[pymethods]
impl PyAquilaContractFunctionCall {
    fn call(&self, py: Python<'_>) -> PyResult<PyObject> {
        let caller = PyAquilaContractCaller {
            core: self.core.clone(),
            block_identifier: Value::String("latest".to_owned()),
        };

        let mut args = Vec::with_capacity(self.args_values.len());
        for value in &self.args_values {
            args.push(dyn_to_py(py, value)?);
        }
        let args_tuple = PyTuple::new(py, args);
        caller.call_function(py, &self.method_name, Some(args_tuple.as_ref()))
    }

    fn build_transaction(&self, py: Python<'_>, tx_params: &PyAny) -> PyResult<PyObject> {
        let tx_params_json = py_to_json(tx_params)?;
        let mut tx = tx_params_json
            .as_object()
            .cloned()
            .ok_or_else(|| AquilaWeb3ValueError::new_err("tx_params must be a dict"))?;

        let contract = PyAquilaContract {
            core: self.core.clone(),
        };

        let mut args = Vec::with_capacity(self.args_values.len());
        for value in &self.args_values {
            args.push(dyn_to_py(py, value)?);
        }
        let args_tuple = PyTuple::new(py, args);
        let call_data = contract.encode_abi(py, &self.method_name, Some(args_tuple.as_ref()))?;

        tx.insert("to".to_owned(), Value::String(self.core.address.clone()));
        tx.insert("data".to_owned(), Value::String(call_data));

        json_to_py(py, &Value::Object(tx))
    }
}

#[pyclass(module = "aquila._native", unsendable)]
#[derive(Clone)]
/// Entry point object mirroring the high level Web3 client shape.
struct PyAquilaWeb3 {
    provider: PyAquilaHttpProvider,
    ens: Option<PyObject>,
}

#[pymethods]
impl PyAquilaWeb3 {
    #[new]
    #[pyo3(signature=(provider, ens=None))]
    fn new(provider: PyAquilaHttpProvider, ens: Option<PyObject>) -> Self {
        Self { provider, ens }
    }

    #[getter]
    fn eth(&self) -> PyAquilaEth {
        PyAquilaEth {
            provider: self.provider.clone(),
        }
    }

    #[getter]
    fn net(&self) -> PyAquilaNet {
        PyAquilaNet {
            provider: self.provider.clone(),
        }
    }

    #[getter]
    fn manager(&self) -> PyAquilaManager {
        PyAquilaManager {
            provider: self.provider.clone(),
        }
    }

    #[getter]
    fn codec(&self) -> PyAquilaCodec {
        PyAquilaCodec
    }

    #[getter]
    fn ens(&self) -> Option<PyObject> {
        self.ens.clone()
    }

    fn is_connected(&self) -> bool {
        self.provider
            .call_rpc("net_version", Value::Array(Vec::new()))
            .is_ok()
    }

    #[staticmethod]
    #[pyo3(signature=(endpoint_uri, request_kwargs=None))]
    fn HTTPProvider(
        endpoint_uri: String,
        request_kwargs: Option<&PyDict>,
    ) -> PyResult<PyAquilaHttpProvider> {
        PyAquilaHttpProvider::new(endpoint_uri, request_kwargs)
    }

    #[staticmethod]
    fn keccak(data: &[u8]) -> PyAquilaHexBytes {
        PyAquilaHexBytes {
            data: keccak256(data).to_vec(),
        }
    }

    #[staticmethod]
    fn solidity_keccak(abi_types: Vec<String>, values: &PyAny) -> PyResult<PyAquilaHexBytes> {
        let mut parsed = Vec::with_capacity(abi_types.len());
        for ty in abi_types {
            parsed.push(DynSolType::parse(&ty).map_err(|error| {
                AquilaWeb3ValueError::new_err(format!("invalid solidity type {ty:?}: {error}"))
            })?);
        }

        let dyn_values = py_to_dyn_values(values, &parsed)?;
        let mut packed = Vec::new();
        for value in &dyn_values {
            packed.extend_from_slice(&value.abi_encode_packed());
        }

        Ok(PyAquilaHexBytes {
            data: keccak256(packed).to_vec(),
        })
    }
}

#[pyfunction]
fn keccak_bytes(data: &[u8]) -> PyAquilaHexBytes {
    PyAquilaHexBytes {
        data: keccak256(data).to_vec(),
    }
}

#[pyfunction]
fn to_checksum_address(address: &str) -> PyResult<String> {
    normalize_address(address)
}

#[pyfunction]
fn solidity_keccak(abi_types: Vec<String>, values: &PyAny) -> PyResult<PyAquilaHexBytes> {
    PyAquilaWeb3::solidity_keccak(abi_types, values)
}

#[pyfunction]
fn find_matching_event_abi_py(
    py: Python<'_>,
    abi: &PyAny,
    event_name: &str,
    _argument_names: Option<&PyAny>,
) -> PyResult<PyObject> {
    let abi_json = py_to_json(abi)?;
    let Some(entries) = abi_json.as_array() else {
        return Err(AquilaWeb3ValueError::new_err("abi must be a list"));
    };

    for entry in entries {
        if entry.get("type").and_then(Value::as_str) == Some("event")
            && entry.get("name").and_then(Value::as_str) == Some(event_name)
        {
            return json_to_py(py, entry);
        }
    }

    Err(AquilaWeb3ValueError::new_err(format!(
        "event {event_name:?} not found",
    )))
}

#[pyfunction]
fn construct_event_filter_params_py(
    py: Python<'_>,
    _event_abi: &PyAny,
    _abi_codec: &PyAny,
    contract_address: &str,
    _argument_filters: &PyAny,
    from_block: u64,
    to_block: &PyAny,
) -> PyResult<PyObject> {
    let payload = PyDict::new(py);
    payload.set_item("address", normalize_address(contract_address)?)?;
    payload.set_item("fromBlock", to_quantity(from_block))?;
    if let Ok(v) = to_block.extract::<u64>() {
        payload.set_item("toBlock", to_quantity(v))?;
    } else {
        payload.set_item("toBlock", to_block.extract::<String>()?)?;
    }
    payload.set_item("topics", PyList::empty(py))?;
    Ok((PyList::empty(py), payload).into_py(py))
}

#[pyfunction]
fn decode_event_data_py(
    _py: Python<'_>,
    _event_abi: &PyAny,
    _topics: &PyAny,
    _data: &[u8],
    _codec: &PyAny,
) -> PyResult<PyObject> {
    Err(AquilaWeb3Exception::new_err(
        "decode_event_data_py is pending full Alloy event decoding implementation",
    ))
}

/// Registers all classes functions and exceptions in the native Python module.
pub(crate) fn register(py: Python<'_>, module: &PyModule) -> PyResult<()> {
    module.add_class::<PyAquilaHttpProvider>()?;
    module.add_class::<PyAquilaWeb3>()?;
    module.add_class::<PyAquilaEth>()?;
    module.add_class::<PyAquilaNet>()?;
    module.add_class::<PyAquilaManager>()?;
    module.add_class::<PyAquilaCodec>()?;
    module.add_class::<PyAquilaContract>()?;
    module.add_class::<PyAquilaContractCaller>()?;
    module.add_class::<PyAquilaContractFunctions>()?;
    module.add_class::<PyAquilaContractFunctionCall>()?;
    module.add_class::<PyAquilaHexBytes>()?;

    module.add_function(wrap_pyfunction!(keccak_bytes, module)?)?;
    module.add_function(wrap_pyfunction!(to_checksum_address, module)?)?;
    module.add_function(wrap_pyfunction!(solidity_keccak, module)?)?;
    module.add_function(wrap_pyfunction!(find_matching_event_abi_py, module)?)?;
    module.add_function(wrap_pyfunction!(construct_event_filter_params_py, module)?)?;
    module.add_function(wrap_pyfunction!(decode_event_data_py, module)?)?;

    module.add("AquilaWeb3Exception", py.get_type::<AquilaWeb3Exception>())?;
    module.add(
        "AquilaBadFunctionCallOutput",
        py.get_type::<AquilaBadFunctionCallOutput>(),
    )?;
    module.add(
        "AquilaInvalidAddress",
        py.get_type::<AquilaInvalidAddress>(),
    )?;
    module.add(
        "AquilaTransactionNotFound",
        py.get_type::<AquilaTransactionNotFound>(),
    )?;
    module.add(
        "AquilaWeb3ValueError",
        py.get_type::<AquilaWeb3ValueError>(),
    )?;

    Ok(())
}
