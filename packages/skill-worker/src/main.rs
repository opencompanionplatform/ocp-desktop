#![forbid(unsafe_code)]

use ocp_calculator_skill_demo::{CalculatorOp, CalculatorRuntime};
use ocp_skill_capability::{CapabilityManifest, ExecutionBackend, Limits};
use ocp_skill_runtime::{
    ToolBinding, WorkerRequest, WorkerResponse, WORKER_REQUEST_SCHEMA_V1, WORKER_RESPONSE_SCHEMA_V1,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};
use wasmtime::{Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

const GENERIC_WASM_FUEL_PER_CALL: u64 = 1_000_000;

#[derive(Debug)]
struct Args {
    skill_id: String,
    skill_root: PathBuf,
    executor: Option<String>,
    binding: Option<ToolBinding>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CalculatorInput {
    operation: String,
    lhs: i64,
    rhs: i64,
}

struct WasmState {
    limits: StoreLimits,
}

struct GenericWasmRuntime {
    engine: Engine,
    module: Module,
    limits: Limits,
    export_name: String,
}

impl GenericWasmRuntime {
    fn prepare(
        skill_root: &Path,
        manifest: &CapabilityManifest,
        module_path: &str,
        export_name: &str,
    ) -> Result<Self, String> {
        if manifest.execution.backend != ExecutionBackend::Wasm {
            return Err("generic WASM binding requires execution.backend=wasm".into());
        }
        if !valid_wasm_module_path(module_path) {
            return Err(
                "generic WASM module path must be one exact safe scripts/<file>.wasm resource"
                    .into(),
            );
        }
        let bytes = fs::read(skill_root.join(module_path))
            .map_err(|error| format!("cannot read generic WASM module: {error}"))?;
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|error| error.to_string())?;
        let module = Module::new(&engine, &bytes)
            .map_err(|error| format!("generic WASM compile failed: {error}"))?;
        if let Some(import) = module.imports().next() {
            return Err(format!(
                "generic WASM modules may not import host authority: {}::{}",
                import.module(),
                import.name()
            ));
        }
        Ok(Self {
            engine,
            module,
            limits: manifest.limits.clone(),
            export_name: export_name.to_owned(),
        })
    }

    fn call(&self, arguments: Value, max_output_bytes: usize) -> Result<Value, String> {
        let input = serde_json::to_vec(&arguments).map_err(|error| error.to_string())?;
        if input.len() > i32::MAX as usize {
            return Err("generic WASM input is too large".into());
        }
        let max_memory_bytes = usize::try_from(self.limits.memory_mb)
            .unwrap_or(usize::MAX)
            .saturating_mul(1024 * 1024);
        let state = WasmState {
            limits: StoreLimitsBuilder::new()
                .memory_size(max_memory_bytes)
                .build(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(GENERIC_WASM_FUEL_PER_CALL)
            .map_err(|error| format!("cannot set generic WASM fuel: {error}"))?;
        let linker = Linker::<WasmState>::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &self.module)
            .map_err(|error| format!("generic WASM instantiate failed: {error}"))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| "generic WASM module must export memory".to_owned())?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&mut store, "ocp_alloc")
            .map_err(|_| "generic WASM module must export ocp_alloc(i32)->i32".to_owned())?;
        let call = instance
            .get_typed_func::<(i32, i32), i64>(&mut store, &self.export_name)
            .map_err(|_| {
                format!(
                    "generic WASM export '{}' must have signature (i32,i32)->i64",
                    self.export_name
                )
            })?;
        let input_ptr = alloc
            .call(&mut store, input.len() as i32)
            .map_err(|error| format!("generic WASM allocation trapped: {error}"))?;
        if input_ptr < 0 {
            return Err("generic WASM allocator returned a negative pointer".into());
        }
        memory
            .write(&mut store, input_ptr as usize, &input)
            .map_err(|error| format!("generic WASM input write failed: {error}"))?;
        let packed =
            call.call(&mut store, (input_ptr, input.len() as i32))
                .map_err(|error| format!("generic WASM tool trapped: {error}"))? as u64;
        let output_ptr = (packed >> 32) as u32 as usize;
        let output_len = (packed & 0xffff_ffff) as u32 as usize;
        if output_len > max_output_bytes {
            return Err(format!(
                "generic WASM output exceeded host limit: {output_len} > {max_output_bytes}"
            ));
        }
        let mut output = vec![0u8; output_len];
        memory
            .read(&store, output_ptr, &mut output)
            .map_err(|error| format!("generic WASM output read failed: {error}"))?;
        serde_json::from_slice(&output)
            .map_err(|error| format!("generic WASM output is not valid JSON: {error}"))
    }
}

fn valid_wasm_module_path(value: &str) -> bool {
    if !value.starts_with("scripts/") || !value.to_ascii_lowercase().ends_with(".wasm") {
        return false;
    }
    let name = &value["scripts/".len()..];
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !Path::new(value).is_absolute()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'.' | b'_' | b' ' | b'+' | b'(' | b')' | b'-')
        })
}

fn parse_args() -> Result<Args, String> {
    let mut skill_id = None;
    let mut skill_root = None;
    let mut executor = None;
    let mut binding = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--skill-id" => skill_id = args.next(),
            "--skill-root" => skill_root = args.next().map(PathBuf::from),
            "--executor" => executor = args.next(),
            "--binding-json" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--binding-json requires a value".to_owned())?;
                binding = Some(
                    serde_json::from_str(&value)
                        .map_err(|error| format!("invalid --binding-json: {error}"))?,
                );
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if executor.is_some() && binding.is_some() {
        return Err("--executor and --binding-json are mutually exclusive".into());
    }
    Ok(Args {
        skill_id: skill_id.ok_or_else(|| "--skill-id is required".to_owned())?,
        skill_root: skill_root.ok_or_else(|| "--skill-root is required".to_owned())?,
        executor,
        binding,
    })
}

fn write_response(response: &WorkerResponse) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, response).map_err(|error| error.to_string())?;
    stdout
        .write_all(b"\n")
        .and_then(|_| stdout.flush())
        .map_err(|error| error.to_string())
}

fn response_ok(payload: Value) -> WorkerResponse {
    WorkerResponse {
        schema: WORKER_RESPONSE_SCHEMA_V1.to_owned(),
        ok: true,
        payload: Some(payload),
        error: None,
    }
}

fn response_error(message: impl Into<String>) -> WorkerResponse {
    WorkerResponse {
        schema: WORKER_RESPONSE_SCHEMA_V1.to_owned(),
        ok: false,
        payload: None,
        error: Some(message.into()),
    }
}

fn read_requests(mut invoke: impl FnMut(Value) -> Result<Value, String>) -> Result<(), String> {
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| format!("stdin read failed: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let request: WorkerRequest = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                write_response(&response_error(format!("invalid request JSON: {error}")))?;
                continue;
            }
        };
        if request.schema != WORKER_REQUEST_SCHEMA_V1 {
            write_response(&response_error(format!(
                "unsupported request schema: {}",
                request.schema
            )))?;
            continue;
        }
        match invoke(request.arguments) {
            Ok(payload) => write_response(&response_ok(payload))?,
            Err(error) => write_response(&response_error(error))?,
        }
    }
    Ok(())
}

fn run_calculator(args: &Args, manifest: &CapabilityManifest) -> Result<(), String> {
    if manifest.execution.backend != ExecutionBackend::Wasm {
        return Err("calculator worker requires execution.backend=wasm".into());
    }
    let runtime = CalculatorRuntime::prepare(&args.skill_root, manifest)
        .map_err(|error| error.to_string())?;
    read_requests(|arguments| {
        let input: CalculatorInput = serde_json::from_value(arguments)
            .map_err(|error| format!("invalid calculator arguments: {error}"))?;
        let operation = match input.operation.as_str() {
            "add" => CalculatorOp::Add,
            "subtract" => CalculatorOp::Subtract,
            "multiply" => CalculatorOp::Multiply,
            "divide" => CalculatorOp::Divide,
            other => return Err(format!("unsupported calculator operation: {other}")),
        };
        let result = runtime
            .calculate(operation, input.lhs, input.rhs)
            .map_err(|error| error.to_string())?;
        Ok(serde_json::json!({
            "operation": input.operation,
            "lhs": input.lhs,
            "rhs": input.rhs,
            "result": result,
        }))
    })
}

fn run_generic_wasm(
    args: &Args,
    manifest: &CapabilityManifest,
    module: &str,
    export_name: &str,
) -> Result<(), String> {
    let runtime = GenericWasmRuntime::prepare(&args.skill_root, manifest, module, export_name)?;
    let limit = manifest.limits.max_output_bytes as usize;
    read_requests(|arguments| runtime.call(arguments, limit))
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let manifest_source = fs::read_to_string(args.skill_root.join("ocp.skill.json"))
        .map_err(|error| format!("cannot read ocp.skill.json: {error}"))?;
    let manifest = CapabilityManifest::parse(&manifest_source, &args.skill_id)
        .map_err(|error| format!("invalid capability manifest: {error}"))?;

    if args.executor.as_deref() == Some("calculator") {
        return run_calculator(&args, &manifest);
    }
    match args.binding.as_ref() {
        Some(ToolBinding::Wasm {
            module,
            export_name,
        }) => run_generic_wasm(&args, &manifest, module, export_name),
        Some(ToolBinding::Prompt) => Err("prompt binding does not use the Skill worker".into()),
        Some(ToolBinding::Mcp { .. }) => {
            Err("MCP binding does not use the WASM Skill worker".into())
        }
        Some(ToolBinding::LegacyCalculator) => {
            Err("legacy calculator binding must use --executor calculator".into())
        }
        None => Err("either --executor or --binding-json is required".into()),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("[ocp-skill-worker] {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(skill_id: &str) -> CapabilityManifest {
        CapabilityManifest::parse(
            &format!(r#"{{"schema":"ocp.skill/1","skillId":"{skill_id}","execution":{{"backend":"wasm"}},"limits":{{"memoryMb":16,"timeoutMs":1000,"maxOutputBytes":4096,"maxConcurrency":1,"maxEventsPerSecond":10}}}}"#),
            skill_id,
        )
        .unwrap()
    }

    #[test]
    fn generic_wasm_json_abi_returns_bounded_json_without_host_imports() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("scripts")).unwrap();
        let wasm = wat::parse_str(
            r#"(module
              (memory (export "memory") 1)
              (data (i32.const 2048) "{\22x\22:1}")
              (func (export "ocp_alloc") (param i32) (result i32)
                i32.const 1024)
              (func (export "ocp_tool_call") (param i32 i32) (result i64)
                i64.const 8796093022215))"#,
        )
        .unwrap();
        fs::write(temp.path().join("scripts/tool.wasm"), wasm).unwrap();
        let runtime = GenericWasmRuntime::prepare(
            temp.path(),
            &manifest("generic-wasm"),
            "scripts/tool.wasm",
            "ocp_tool_call",
        )
        .unwrap();
        let result = runtime
            .call(serde_json::json!({"input":"ignored"}), 4096)
            .unwrap();
        assert_eq!(result, serde_json::json!({"x":1}));
    }

    #[test]
    fn generic_wasm_rejects_host_imports() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("scripts")).unwrap();
        let wasm = wat::parse_str(r#"(module (import "host" "danger" (func)))"#).unwrap();
        fs::write(temp.path().join("scripts/tool.wasm"), wasm).unwrap();
        let error = GenericWasmRuntime::prepare(
            temp.path(),
            &manifest("generic-wasm"),
            "scripts/tool.wasm",
            "ocp_tool_call",
        )
        .err()
        .unwrap();
        assert!(error.contains("may not import host authority"));
    }
}
