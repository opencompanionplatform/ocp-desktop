//! Phase 6.7 calculator Agent Skill demo.
//!
//! This crate is intentionally a demo harness, not the final generic Skill
//! executor. It proves that an Agent Skill can be discovered, bound to a
//! deny-by-default OCP capability manifest, checked by the Capability Broker,
//! and executed with direct Wasmtime without importing any host capability.

#![forbid(unsafe_code)]

use ocp_skill_capability::{CapabilityManifest, Limits};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use wasmtime::{Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

const CALCULATOR_WAT: &str = "runtime/calculator.wat";
const FUEL_PER_CALL: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum CalculatorOp {
    Add = 0,
    Subtract = 1,
    Multiply = 2,
    Divide = 3,
}

#[derive(Debug)]
pub enum CalculatorError {
    Io(String),
    Compile(String),
    UnexpectedImport(String),
    Instantiate(String),
    MissingExport,
    Trap(String),
}

impl fmt::Display for CalculatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "calculator skill I/O error: {message}"),
            Self::Compile(message) => write!(f, "calculator WASM compile error: {message}"),
            Self::UnexpectedImport(name) => {
                write!(f, "calculator WASM unexpectedly imports '{name}'")
            }
            Self::Instantiate(message) => write!(f, "calculator WASM instantiate error: {message}"),
            Self::MissingExport => write!(f, "calculator WASM is missing the calculate export"),
            Self::Trap(message) => write!(f, "calculator WASM trapped: {message}"),
        }
    }
}

impl std::error::Error for CalculatorError {}

struct RuntimeState {
    limits: StoreLimits,
}

/// Prepared direct-Wasmtime calculator module. The Engine and Module are reused,
/// while each call gets a fresh Store/Instance so guest state cannot leak across
/// invocations.
pub struct CalculatorRuntime {
    engine: Engine,
    module: Module,
    limits: Limits,
}

impl CalculatorRuntime {
    pub fn prepare(
        skill_root: &Path,
        manifest: &CapabilityManifest,
    ) -> Result<Self, CalculatorError> {
        let wat_path = skill_root.join(CALCULATOR_WAT);
        let wat_source =
            fs::read(&wat_path).map_err(|error| CalculatorError::Io(error.to_string()))?;
        let wasm = wat::parse_bytes(&wat_source)
            .map_err(|error| CalculatorError::Compile(error.to_string()))?;

        let mut config = Config::new();
        config.consume_fuel(true);
        let engine =
            Engine::new(&config).map_err(|error| CalculatorError::Compile(error.to_string()))?;
        let module = Module::new(&engine, wasm.as_ref())
            .map_err(|error| CalculatorError::Compile(error.to_string()))?;

        if let Some(import) = module.imports().next() {
            return Err(CalculatorError::UnexpectedImport(format!(
                "{}::{}",
                import.module(),
                import.name()
            )));
        }

        Ok(Self {
            engine,
            module,
            limits: manifest.limits.clone(),
        })
    }

    pub fn calculate(
        &self,
        operation: CalculatorOp,
        lhs: i64,
        rhs: i64,
    ) -> Result<i64, CalculatorError> {
        let max_memory_bytes = usize::try_from(self.limits.memory_mb)
            .unwrap_or(usize::MAX)
            .saturating_mul(1024 * 1024);
        let state = RuntimeState {
            limits: StoreLimitsBuilder::new()
                .memory_size(max_memory_bytes)
                .build(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(FUEL_PER_CALL)
            .map_err(|error| CalculatorError::Instantiate(error.to_string()))?;

        let linker = Linker::<RuntimeState>::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &self.module)
            .map_err(|error| CalculatorError::Instantiate(error.to_string()))?;
        let calculate = instance
            .get_typed_func::<(i32, i64, i64), i64>(&mut store, "calculate")
            .map_err(|_| CalculatorError::MissingExport)?;

        calculate
            .call(&mut store, (operation as i32, lhs, rhs))
            .map_err(|error| CalculatorError::Trap(error.to_string()))
    }
}

#[must_use]
pub fn demo_skill_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("skills")
        .join("calculator")
}
