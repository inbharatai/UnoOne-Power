//! Small, bounded WASI Preview 1 runtime core for SmartVM workers.
//!
//! This crate is deliberately only the guest runtime. It is not a Windows
//! process sandbox or a general-purpose VM. The caller must run it in a
//! separately contained worker process before exposing it to untrusted code.
//! Each call creates a fresh Wasmi engine/store, exposes only bounded stdin,
//! bounded stdout and discard-only stderr, and grants no filesystem, network,
//! environment or argument capabilities.

use std::io::{self, Write};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use wasmi::{Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder};
use wasmi_wasi::sync::{add_to_externals, WasiCtxBuilder};
use wasmi_wasi::wasi_common::pipe::{ReadPipe, WritePipe};

pub const MAX_MODULE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_FUEL: u64 = 50_000_000;
pub const REQUEST_MAGIC: &[u8; 4] = b"UOW1";
pub const RESPONSE_MAGIC: &[u8; 4] = b"UOR1";
pub const REQUEST_HEADER_BYTES: usize = 28;
pub const RESPONSE_HEADER_BYTES: usize = 20;
pub const RESPONSE_STATUS_OK: u32 = 0;
pub const RESPONSE_STATUS_INVALID_REQUEST: u32 = 1;
pub const RESPONSE_STATUS_MODULE_REJECTED: u32 = 2;
pub const RESPONSE_STATUS_FUEL_EXHAUSTED: u32 = 3;
pub const RESPONSE_STATUS_GUEST_FAILED: u32 = 4;
pub const RESPONSE_STATUS_OUTPUT_LIMIT: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunLimits {
    pub module_bytes: usize,
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub memory_bytes: usize,
    pub fuel: u64,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            module_bytes: MAX_MODULE_BYTES,
            input_bytes: MAX_INPUT_BYTES,
            output_bytes: MAX_OUTPUT_BYTES,
            memory_bytes: MAX_MEMORY_BYTES,
            fuel: DEFAULT_FUEL,
        }
    }
}

impl RunLimits {
    fn validate(self) -> Result<Self, RunError> {
        if self.module_bytes == 0 || self.module_bytes > MAX_MODULE_BYTES {
            return Err(RunError::InvalidLimit("module_bytes"));
        }
        if self.input_bytes > MAX_INPUT_BYTES {
            return Err(RunError::InvalidLimit("input_bytes"));
        }
        if self.output_bytes > MAX_OUTPUT_BYTES {
            return Err(RunError::InvalidLimit("output_bytes"));
        }
        if self.memory_bytes < 65_536 || self.memory_bytes > MAX_MEMORY_BYTES {
            return Err(RunError::InvalidLimit("memory_bytes"));
        }
        if self.fuel == 0 || self.fuel > DEFAULT_FUEL {
            return Err(RunError::InvalidLimit("fuel"));
        }
        Ok(self)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    InvalidLimit(&'static str),
    ModuleTooLarge { actual: usize, limit: usize },
    InputTooLarge { actual: usize, limit: usize },
    OutputLimitExceeded { limit: usize },
    FuelExhausted,
    ModuleRejected(String),
    GuestFailed(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidLimit(name) => write!(f, "invalid SmartVM limit: {name}"),
            Self::ModuleTooLarge { actual, limit } => {
                write!(f, "module is {actual} bytes; limit is {limit}")
            }
            Self::InputTooLarge { actual, limit } => {
                write!(f, "input is {actual} bytes; limit is {limit}")
            }
            Self::OutputLimitExceeded { limit } => {
                write!(f, "guest output exceeded the {limit}-byte limit")
            }
            Self::FuelExhausted => f.write_str("guest instruction fuel exhausted"),
            Self::ModuleRejected(reason) => write!(f, "WASI module rejected: {reason}"),
            Self::GuestFailed(reason) => write!(f, "WASI guest failed: {reason}"),
        }
    }
}

impl std::error::Error for RunError {}

#[derive(Debug, PartialEq, Eq)]
pub struct RunResult {
    pub stdout: Vec<u8>,
    pub fuel_used: u64,
    pub elapsed_micros: u128,
}

struct StoreState {
    wasi: wasmi_wasi::WasiCtx,
    limits: StoreLimits,
}

/// Execute one WASI Preview 1 module with no host filesystem/network grants.
///
/// The host process must impose a hard wall-clock deadline and OS process
/// memory limit around this call. Fuel bounds guest instructions; it does not
/// bound module parsing time or Wasmi's own native allocations.
pub fn run_wasi_module(
    module_bytes: &[u8],
    input: &[u8],
    limits: RunLimits,
) -> Result<RunResult, RunError> {
    let limits = limits.validate()?;
    if module_bytes.len() > limits.module_bytes {
        return Err(RunError::ModuleTooLarge {
            actual: module_bytes.len(),
            limit: limits.module_bytes,
        });
    }
    if input.len() > limits.input_bytes {
        return Err(RunError::InputTooLarge {
            actual: input.len(),
            limit: limits.input_bytes,
        });
    }

    let started = Instant::now();
    let mut config = Config::default();
    config.consume_fuel(true).allow_start_fn(false);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, module_bytes)
        .map_err(|error| RunError::ModuleRejected(error.to_string()))?;

    let output_state = Arc::new(RwLock::new(CappedBuffer::new(limits.output_bytes)));
    let stdout = WritePipe::from_shared(Arc::clone(&output_state));
    let mut wasi = WasiCtxBuilder::new();
    wasi.stdin(Box::new(ReadPipe::from(input.to_vec())))
        .stdout(Box::new(stdout.clone()))
        .stderr(Box::new(WritePipe::new(CappedBuffer::new(4096))));
    // Intentionally do not call inherit_env, args, preopened_dir, or
    // preopened_socket. The module receives only its input and output streams.

    let store_limits = StoreLimitsBuilder::new()
        .memory_size(limits.memory_bytes)
        .memories(1)
        .tables(1)
        .table_elements(1024)
        .instances(1)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(
        &engine,
        StoreState {
            wasi: wasi.build(),
            limits: store_limits,
        },
    );
    store.limiter(|state| &mut state.limits);
    store
        .set_fuel(limits.fuel)
        .map_err(|error| RunError::GuestFailed(error.to_string()))?;

    let mut imports = Vec::new();
    add_to_externals(&mut store, &module, &mut imports, |state| &mut state.wasi)
        .map_err(|error| RunError::ModuleRejected(error.to_string()))?;
    let instance = Instance::new(&mut store, &module, &imports).map_err(classify_guest_error)?;
    let start = instance
        .get_typed_func::<(), ()>(&store, "_start")
        .map_err(|error| RunError::ModuleRejected(error.to_string()))?;
    let guest_result = start.call(&mut store, ());
    if let Err(error) = guest_result {
        if output_state
            .read()
            .map(|output| output.overflowed)
            .unwrap_or(true)
        {
            return Err(RunError::OutputLimitExceeded {
                limit: limits.output_bytes,
            });
        }
        return Err(classify_guest_error(error));
    }

    let fuel_left = store
        .get_fuel()
        .map_err(|error| RunError::GuestFailed(error.to_string()))?;
    drop(store);
    drop(stdout);
    let output = Arc::try_unwrap(output_state)
        .map_err(|_| RunError::GuestFailed("stdout remained shared after guest exit".into()))?
        .into_inner()
        .map_err(|_| RunError::GuestFailed("stdout buffer lock was poisoned".into()))?;
    if output.overflowed {
        return Err(RunError::OutputLimitExceeded {
            limit: limits.output_bytes,
        });
    }

    Ok(RunResult {
        stdout: output.bytes,
        fuel_used: limits.fuel.saturating_sub(fuel_left),
        elapsed_micros: started.elapsed().as_micros(),
    })
}

fn classify_guest_error(error: wasmi::Error) -> RunError {
    if error.to_string().to_ascii_lowercase().contains("fuel") {
        RunError::FuelExhausted
    } else {
        RunError::GuestFailed(error.to_string())
    }
}

/// Process one length-bounded binary request from the AppContainer launcher.
/// The worker accepts exactly one request and emits exactly one response.
pub fn serve_one<R: io::Read, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut header = [0_u8; REQUEST_HEADER_BYTES];
    if reader.read_exact(&mut header).is_err() {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }
    if &header[..4] != REQUEST_MAGIC {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }

    let module_len = u32::from_le_bytes(header[4..8].try_into().expect("fixed header")) as usize;
    let input_len = u32::from_le_bytes(header[8..12].try_into().expect("fixed header")) as usize;
    let memory_bytes =
        u32::from_le_bytes(header[12..16].try_into().expect("fixed header")) as usize;
    let output_bytes =
        u32::from_le_bytes(header[16..20].try_into().expect("fixed header")) as usize;
    let fuel = u64::from_le_bytes(header[20..28].try_into().expect("fixed header"));
    if module_len > MAX_MODULE_BYTES || input_len > MAX_INPUT_BYTES {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }

    let limits = RunLimits {
        module_bytes: MAX_MODULE_BYTES,
        input_bytes: MAX_INPUT_BYTES,
        output_bytes,
        memory_bytes,
        fuel,
    };
    if limits.validate().is_err() {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }

    let mut module = vec![0_u8; module_len];
    let mut input = vec![0_u8; input_len];
    if reader.read_exact(&mut module).is_err() || reader.read_exact(&mut input).is_err() {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }
    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing)? != 0 {
        return write_worker_error(writer, RESPONSE_STATUS_INVALID_REQUEST);
    }

    match run_wasi_module(&module, &input, limits) {
        Ok(result) => {
            writer.write_all(RESPONSE_MAGIC)?;
            writer.write_all(&RESPONSE_STATUS_OK.to_le_bytes())?;
            writer.write_all(&result.fuel_used.to_le_bytes())?;
            writer.write_all(&(result.stdout.len() as u32).to_le_bytes())?;
            writer.write_all(&result.stdout)?;
        }
        Err(error) => {
            let status = match error {
                RunError::InvalidLimit(_)
                | RunError::ModuleTooLarge { .. }
                | RunError::InputTooLarge { .. } => RESPONSE_STATUS_INVALID_REQUEST,
                RunError::ModuleRejected(_) => RESPONSE_STATUS_MODULE_REJECTED,
                RunError::FuelExhausted => RESPONSE_STATUS_FUEL_EXHAUSTED,
                RunError::GuestFailed(_) => RESPONSE_STATUS_GUEST_FAILED,
                RunError::OutputLimitExceeded { .. } => RESPONSE_STATUS_OUTPUT_LIMIT,
            };
            write_worker_error(writer, status)?;
        }
    }
    writer.flush()
}

fn write_worker_error<W: Write>(writer: &mut W, status: u32) -> io::Result<()> {
    writer.write_all(RESPONSE_MAGIC)?;
    writer.write_all(&status.to_le_bytes())?;
    writer.write_all(&0_u64.to_le_bytes())?;
    writer.write_all(&0_u32.to_le_bytes())?;
    writer.flush()
}

struct CappedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl CappedBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(limit.min(16 * 1024)),
            limit,
            overflowed: false,
        }
    }
}

impl Write for CappedBuffer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let remaining = self.limit.saturating_sub(self.bytes.len());
        let copied = remaining.min(buffer.len());
        self.bytes.extend_from_slice(&buffer[..copied]);
        if copied != buffer.len() {
            self.overflowed = true;
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "SmartVM output limit exceeded",
            ));
        }
        Ok(copied)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str, input: &[u8], limits: RunLimits) -> Result<RunResult, RunError> {
        let wasm = wat::parse_str(source).expect("test WAT must compile");
        run_wasi_module(&wasm, input, limits)
    }

    const PRINT_STDIN: &str = r#"
        (module
          (import "wasi_snapshot_preview1" "fd_read"
            (func $read (param i32 i32 i32 i32) (result i32)))
          (import "wasi_snapshot_preview1" "fd_write"
            (func $write (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1 1)
          (func (export "_start")
            (local $count i32)
            (i32.store (i32.const 0) (i32.const 128))
            (i32.store (i32.const 4) (i32.const 64))
            (drop (call $read (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 8)))
            (local.set $count (i32.load (i32.const 8)))
            (i32.store (i32.const 16) (i32.const 128))
            (i32.store (i32.const 20) (local.get $count))
            (drop (call $write (i32.const 1) (i32.const 16) (i32.const 1) (i32.const 24))))
        )"#;

    #[test]
    fn wasi_module_reads_input_and_writes_bounded_output() {
        let result = run(PRINT_STDIN, b"adaptive", RunLimits::default()).unwrap();
        assert_eq!(result.stdout, b"adaptive");
        assert!(result.fuel_used > 0);
    }

    #[test]
    fn non_wasi_imports_are_rejected_before_guest_execution() {
        let source = r#"(module (import "env" "read_host_file" (func)) (func (export "_start")))"#;
        let error = run(source, b"", RunLimits::default()).unwrap_err();
        assert!(matches!(error, RunError::ModuleRejected(_)));
    }

    #[test]
    fn wasm_start_section_is_rejected() {
        let source = r#"(module (func $start) (start $start) (func (export "_start")))"#;
        let error = run(source, b"", RunLimits::default()).unwrap_err();
        assert!(matches!(error, RunError::ModuleRejected(_)));
    }

    #[test]
    fn infinite_guest_is_stopped_by_fuel() {
        let source = r#"(module (func (export "_start") (loop $again (br $again))) )"#;
        let limits = RunLimits {
            fuel: 128,
            ..RunLimits::default()
        };
        assert_eq!(run(source, b"", limits), Err(RunError::FuelExhausted));
    }

    #[test]
    fn oversized_input_and_module_are_refused_before_execution() {
        let wasm = wat::parse_str(r#"(module (func (export "_start")))"#).unwrap();
        let input_error = run_wasi_module(
            &wasm,
            b"12345",
            RunLimits {
                input_bytes: 4,
                ..RunLimits::default()
            },
        )
        .unwrap_err();
        assert!(matches!(input_error, RunError::InputTooLarge { .. }));

        let module_error = run_wasi_module(
            &wasm,
            b"",
            RunLimits {
                module_bytes: wasm.len() - 1,
                ..RunLimits::default()
            },
        )
        .unwrap_err();
        assert!(matches!(module_error, RunError::ModuleTooLarge { .. }));
    }

    #[test]
    fn linear_memory_limit_is_enforced_before_execution() {
        let source = r#"(module (memory 2048) (func (export "_start")))"#;
        let limits = RunLimits {
            memory_bytes: 2 * 65_536,
            ..RunLimits::default()
        };
        assert!(matches!(
            run(source, b"", limits),
            Err(RunError::GuestFailed(_))
        ));
    }

    #[test]
    fn stdout_cap_is_enforced() {
        let source = r#"
            (module
              (import "wasi_snapshot_preview1" "fd_write"
                (func $write (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1 1)
              (data (i32.const 128) "12345678")
              (func (export "_start")
                (i32.store (i32.const 0) (i32.const 128))
                (i32.store (i32.const 4) (i32.const 8))
                (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8))))
            )"#;
        let limits = RunLimits {
            output_bytes: 4,
            ..RunLimits::default()
        };
        assert_eq!(
            run(source, b"", limits),
            Err(RunError::OutputLimitExceeded { limit: 4 })
        );
    }

    #[test]
    fn resource_limits_cannot_be_increased_by_a_request() {
        let error = run_wasi_module(
            &[],
            b"",
            RunLimits {
                memory_bytes: MAX_MEMORY_BYTES + 1,
                ..RunLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(error, RunError::InvalidLimit("memory_bytes"));
    }

    #[test]
    fn worker_protocol_executes_one_bounded_wasi_request() {
        let wasm = wat::parse_str(PRINT_STDIN).unwrap();
        let mut request = Vec::new();
        request.extend_from_slice(REQUEST_MAGIC);
        request.extend_from_slice(&(wasm.len() as u32).to_le_bytes());
        request.extend_from_slice(&5_u32.to_le_bytes());
        request.extend_from_slice(&(MAX_MEMORY_BYTES as u32).to_le_bytes());
        request.extend_from_slice(&(MAX_OUTPUT_BYTES as u32).to_le_bytes());
        request.extend_from_slice(&DEFAULT_FUEL.to_le_bytes());
        request.extend_from_slice(&wasm);
        request.extend_from_slice(b"hello");

        let mut response = Vec::new();
        serve_one(&mut request.as_slice(), &mut response).unwrap();
        assert_eq!(&response[..4], RESPONSE_MAGIC);
        assert_eq!(u32::from_le_bytes(response[4..8].try_into().unwrap()), 0);
        let output_len = u32::from_le_bytes(response[16..20].try_into().unwrap()) as usize;
        assert_eq!(
            &response[RESPONSE_HEADER_BYTES..RESPONSE_HEADER_BYTES + output_len],
            b"hello"
        );
    }

    #[test]
    fn worker_protocol_refuses_oversized_limits_and_trailing_data() {
        let mut request = Vec::new();
        request.extend_from_slice(REQUEST_MAGIC);
        request.extend_from_slice(&0_u32.to_le_bytes());
        request.extend_from_slice(&0_u32.to_le_bytes());
        request.extend_from_slice(&((MAX_MEMORY_BYTES as u32) + 1).to_le_bytes());
        request.extend_from_slice(&(MAX_OUTPUT_BYTES as u32).to_le_bytes());
        request.extend_from_slice(&DEFAULT_FUEL.to_le_bytes());
        let mut response = Vec::new();
        serve_one(&mut request.as_slice(), &mut response).unwrap();
        assert_eq!(
            u32::from_le_bytes(response[4..8].try_into().unwrap()),
            RESPONSE_STATUS_INVALID_REQUEST
        );

        request[12..16].copy_from_slice(&(MAX_MEMORY_BYTES as u32).to_le_bytes());
        request.push(0xAA);
        response.clear();
        serve_one(&mut request.as_slice(), &mut response).unwrap();
        assert_eq!(
            u32::from_le_bytes(response[4..8].try_into().unwrap()),
            RESPONSE_STATUS_INVALID_REQUEST
        );
    }

    #[test]
    fn worker_protocol_preserves_safe_guest_failure_category() {
        let mut request = Vec::new();
        request.extend_from_slice(REQUEST_MAGIC);
        request.extend_from_slice(&1_u32.to_le_bytes());
        request.extend_from_slice(&0_u32.to_le_bytes());
        request.extend_from_slice(&(MAX_MEMORY_BYTES as u32).to_le_bytes());
        request.extend_from_slice(&(MAX_OUTPUT_BYTES as u32).to_le_bytes());
        request.extend_from_slice(&DEFAULT_FUEL.to_le_bytes());
        request.push(0);
        let mut response = Vec::new();
        serve_one(&mut request.as_slice(), &mut response).unwrap();
        assert_eq!(
            u32::from_le_bytes(response[4..8].try_into().unwrap()),
            RESPONSE_STATUS_MODULE_REJECTED
        );
        assert_eq!(u32::from_le_bytes(response[16..20].try_into().unwrap()), 0);
    }
}
