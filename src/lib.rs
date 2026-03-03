mod api;
mod errors;
mod utils;

use pyo3::prelude::*;

/// Creates and initializes the Aquila native Python module.
#[pymodule]
fn _native(py: Python<'_>, module: &PyModule) -> PyResult<()> {
    api::register(py, module)
}
