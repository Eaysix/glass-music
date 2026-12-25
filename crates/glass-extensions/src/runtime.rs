//! Ejecuta un método de una extensión en un runtime QuickJS nuevo y aislado.
//! Cada llamada tiene límites de memoria, pila, tiempo y peticiones.

use crate::host::{HostState, LogEntry};
use crate::manifest::Manifest;
use crate::policy::NetworkPolicy;
use rquickjs::{convert::Coerced, Context, Ctx, Function, Runtime};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

const PRELUDE: &str = include_str!("prelude.js");
pub const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Limits {
    pub timeout: Duration,
    pub memory_bytes: usize,
    pub stack_bytes: usize,
    pub response_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            memory_bytes: 96 * 1024 * 1024,
            stack_bytes: 1024 * 1024,
            response_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    /// `None` cuando la extensión no implementa el método.
    pub value: Option<Value>,
    pub logs: Vec<LogEntry>,
}

pub struct Invocation<'a> {
    pub manifest: &'a Manifest,
    pub source: &'a str,
    pub settings: Value,
    pub storage_file: Option<PathBuf>,
    pub policy: NetworkPolicy,
    pub limits: Limits,
}

fn describe(ctx: &Ctx<'_>, error: rquickjs::Error, deadline: Instant) -> String {
    if Instant::now() >= deadline {
        return "La extensión superó el tiempo máximo y se detuvo.".into();
    }
    if matches!(error, rquickjs::Error::Exception) {
        let value = ctx.catch();
        if let Some(exception) = value.as_exception() {
            let message = exception
                .message()
                .unwrap_or_else(|| "Error de JavaScript".into());
            return match exception.stack() {
                Some(stack) if !stack.trim().is_empty() => {
                    format!(
                        "{message}\n{}",
                        stack.lines().take(4).collect::<Vec<_>>().join("\n")
                    )
                }
                _ => message,
            };
        }
        if let Ok(Coerced(text)) = value.get::<Coerced<String>>() {
            return text;
        }
    }
    match error {
        rquickjs::Error::Allocation => "La extensión superó el límite de memoria.".into(),
        other => other.to_string(),
    }
}

impl Invocation<'_> {
    pub fn call(self, method: &str, args: Vec<Value>) -> Result<Outcome, String> {
        if self.source.len() > MAX_SOURCE_BYTES {
            return Err("index.js supera 4 MB.".into());
        }
        let host = Rc::new(RefCell::new(HostState::new(
            self.manifest.clone(),
            self.storage_file,
            self.policy,
            self.limits.timeout,
            self.limits.response_bytes,
        )));
        let deadline = host.borrow().deadline;
        let runtime = Runtime::new().map_err(|e| format!("No se pudo iniciar QuickJS: {e}"))?;
        runtime.set_memory_limit(self.limits.memory_bytes);
        runtime.set_max_stack_size(self.limits.stack_bytes);
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
        let context =
            Context::full(&runtime).map_err(|e| format!("No se pudo iniciar QuickJS: {e}"))?;
        let payload = json!({ "settings": self.settings, "args": args }).to_string();
        let source = self.source;
        let id = self.manifest.id.clone();

        let result: Result<String, String> = context.with(|ctx| {
            let bridge = host.clone();
            let native = Function::new(ctx.clone(), move |op: String, args: String| -> String {
                let parsed = serde_json::from_str(&args).unwrap_or(Value::Null);
                // Una operación nativa nunca vuelve a entrar en JavaScript, así que el préstamo es exclusivo.
                match bridge.borrow_mut().call(&op, parsed) {
                    Ok(value) => json!({ "ok": value }).to_string(),
                    Err(error) => json!({ "error": error }).to_string(),
                }
            })
            .map_err(|e| e.to_string())?;
            ctx.globals()
                .set("__glassHost", native)
                .map_err(|e| e.to_string())?;
            ctx.eval::<(), _>(PRELUDE)
                .map_err(|e| format!("Preludio: {}", describe(&ctx, e, deadline)))?;
            ctx.eval::<(), _>(source)
                .map_err(|e| format!("Al cargar «{id}»: {}", describe(&ctx, e, deadline)))?;
            let invoke: Function = ctx
                .globals()
                .get("__glassInvoke")
                .map_err(|e| e.to_string())?;
            invoke
                .call::<_, String>((method, payload))
                .map_err(|e| describe(&ctx, e, deadline))
        });

        let logs = std::mem::take(&mut host.borrow_mut().logs);
        let text = result?;
        if Instant::now() >= deadline {
            return Err("La extensión superó el tiempo máximo y se detuvo.".into());
        }
        let out: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if let Some(error) = out.get("error").and_then(Value::as_str) {
            return Err(error.chars().take(2_000).collect());
        }
        let missing = out.get("missing").and_then(Value::as_bool).unwrap_or(false);
        Ok(Outcome {
            value: (!missing).then(|| out.get("ok").cloned().unwrap_or(Value::Null)),
            logs,
        })
    }
}

/// Descarga una imagen con los permisos de red de la extensión.
pub fn download_with(
    manifest: &Manifest,
    url: &str,
    policy: NetworkPolicy,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut host = HostState::new(
        manifest.clone(),
        None,
        policy,
        Duration::from_secs(20),
        max_bytes,
    );
    host.download(url)
}
