//! Bounded execution of YouTube's own player-JavaScript transforms.
//!
//! The player script is untrusted remote input. QuickJS runs it in a small
//! compatibility shim with a memory cap and execution deadline; no network or
//! filesystem APIs are exposed to the script.

use rquickjs::{Context, Runtime};
use std::time::{Duration, Instant};

const PLAYER_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const PLAYER_EXECUTION_LIMIT: Duration = Duration::from_secs(4);

const PLAYER_PRELUDE: &str = r#"
globalThis.window = globalThis;
globalThis.self = globalThis;
globalThis.global = globalThis;
globalThis.location = {href:"https://www.youtube.com/", origin:"https://www.youtube.com", hostname:"www.youtube.com", pathname:"/", protocol:"https:"};
globalThis.navigator = {userAgent:"Mozilla/5.0 (Linux; Android 14)", platform:"Android", language:"en-US", languages:["en-US"], maxTouchPoints:1};
const __audify_stub = new Proxy(function(){ return __audify_stub; }, {
    get: function(){ return __audify_stub; },
    apply: function(){ return __audify_stub; },
    construct: function(){ return __audify_stub; }
});
globalThis.document = new Proxy({
    createElement: function(){ return __audify_stub; },
    createElementNS: function(){ return __audify_stub; },
    querySelector: function(){ return null; },
    querySelectorAll: function(){ return []; },
    getElementById: function(){ return null; },
    getElementsByTagName: function(){ return []; },
    addEventListener: function(){}, removeEventListener: function(){},
    documentElement: __audify_stub, body: __audify_stub, head: __audify_stub,
    visibilityState:"visible", readyState:"complete"
}, {get:function(target, key){ return key in target ? target[key] : __audify_stub; }});
globalThis.performance = {now:function(){ return 0; }};
globalThis.console = {log:function(){}, info:function(){}, warn:function(){}, error:function(){}, debug:function(){}};
globalThis.setTimeout = function(){ return 0; };
globalThis.clearTimeout = function(){};
globalThis.setInterval = function(){ return 0; };
globalThis.clearInterval = function(){};
globalThis.requestAnimationFrame = function(){ return 0; };
globalThis.cancelAnimationFrame = function(){};
globalThis.addEventListener = function(){};
globalThis.removeEventListener = function(){};
globalThis.postMessage = function(){};
globalThis.fetch = function(){ return Promise.reject(new Error("network disabled in player transform sandbox")); };
globalThis.XMLHttpRequest = function(){};
globalThis.Image = function(){};
globalThis.MutationObserver = function(){ this.observe=function(){}; this.disconnect=function(){}; };
globalThis.CustomEvent = function(){};
globalThis.Event = function(){};
globalThis.getComputedStyle = function(){ return __audify_stub; };
globalThis.localStorage = {getItem:function(){ return null; }, setItem:function(){}, removeItem:function(){}};
globalThis.sessionStorage = globalThis.localStorage;
"#;

pub(crate) struct PlayerJsCipher {
    _runtime: Runtime,
    context: Context,
    signature_function: String,
    n_function: Option<String>,
}

impl PlayerJsCipher {
    pub(crate) fn new(player_js: &str) -> Option<Self> {
        if player_js.is_empty() || player_js.len() > 8 * 1024 * 1024 {
            return None;
        }
        let signature_function = find_signature_function_name(player_js)?;
        let n_function = find_n_function_name(player_js);
        let runtime = Runtime::new().ok()?;
        runtime.set_memory_limit(PLAYER_MEMORY_LIMIT);
        runtime.set_max_stack_size(512 * 1024);
        let context = Context::full(&runtime).ok()?;
        let deadline = Instant::now() + PLAYER_EXECUTION_LIMIT;
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
        let initialized = context.with(|ctx| {
            ctx.eval::<(), _>(PLAYER_PRELUDE)?;
            // Player bundles may execute browser-only setup after declaring the
            // transform. A setup exception is tolerated if the function exists.
            let _ = ctx.eval::<(), _>(player_js);
            let signature_exists = ctx.eval::<bool, _>(format!(
                "typeof globalThis.{signature_function} === 'function'"
            ))?;
            let n_exists = if let Some(name) = &n_function {
                ctx.eval::<bool, _>(format!("typeof globalThis.{name} === 'function'"))?
            } else {
                false
            };
            Ok::<_, rquickjs::Error>((signature_exists, n_exists))
        });
        runtime.set_interrupt_handler(None);
        let (signature_exists, n_exists) = initialized.ok()?;
        if !signature_exists {
            return None;
        }
        Some(Self {
            _runtime: runtime,
            context,
            signature_function,
            n_function: n_exists.then_some(n_function).flatten(),
        })
    }

    pub(crate) fn decipher_signature(&self, encrypted: &str) -> Option<String> {
        self.call_transform(&self.signature_function, encrypted)
    }

    pub(crate) fn transform_n(&self, value: &str) -> Option<String> {
        self.call_transform(self.n_function.as_deref()?, value)
    }

    fn call_transform(&self, function: &str, input: &str) -> Option<String> {
        if !is_js_function_path(function) || input.len() > 16 * 1024 {
            return None;
        }
        let deadline = Instant::now() + PLAYER_EXECUTION_LIMIT;
        self._runtime
            .set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
        let result = self.context.with(|ctx| {
            ctx.globals().set("__audify_transform_input", input)?;
            ctx.eval::<String, _>(format!(
                "globalThis.{function}(globalThis.__audify_transform_input)"
            ))
        });
        self._runtime.set_interrupt_handler(None);
        result
            .ok()
            .filter(|value| !value.is_empty() && value.len() <= 16 * 1024)
    }
}

fn find_signature_function_name(player_js: &str) -> Option<String> {
    if let Some(name) = find_call_after_marker(player_js, "signature||") {
        return Some(name);
    }
    ["signature\",", "signature',", "sig||", "signature="]
        .into_iter()
        .find_map(|marker| find_call_after_marker(player_js, marker))
}

fn find_n_function_name(player_js: &str) -> Option<String> {
    [
        ".get(\"n\"))&&(b=",
        ".get('n'))&&(b=",
        ".get(\"n\"))&&(c=",
        ".get('n'))&&(c=",
        "n&&(n=",
    ]
    .into_iter()
    .find_map(|marker| find_call_after_marker(player_js, marker))
}

fn find_call_after_marker(source: &str, marker: &str) -> Option<String> {
    let mut offset = 0;
    while let Some(found) = source.get(offset..)?.find(marker) {
        let start = offset + found + marker.len();
        let rest = source.get(start..)?.trim_start();
        let Some(end) = rest.find('(') else {
            offset = start.saturating_add(1);
            continue;
        };
        let candidate = rest[..end].trim();
        if is_js_function_path(candidate) {
            return Some(candidate.to_owned());
        }
        offset = start.saturating_add(1);
    }
    None
}

fn is_js_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '_' || first == '$' || first.is_ascii_alphabetic())
        && chars.all(|character| {
            character == '_' || character == '$' || character.is_ascii_alphanumeric()
        })
}

fn is_js_function_path(value: &str) -> bool {
    !value.is_empty() && value.split('.').all(is_js_identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYER_FIXTURE: &str = r#"
        var SigOps = {
            swap: function(a, b) { var c = a[0]; a[0] = a[b % a.length]; a[b] = c; },
            reverse: function(a) { a.reverse(); }
        };
        function sigTransform(a) {
            a = a.split("");
            SigOps.swap(a, 2);
            SigOps.reverse(a);
            return a.join("");
        }
        function nTransform(a) { return a.split("").reverse().join(""); }
        var signature = "x"; var q = signature||sigTransform(x);
        n&&(n=nTransform(n));
    "#;

    #[test]
    fn discovers_signature_and_n_function_names() {
        assert_eq!(
            find_signature_function_name(PLAYER_FIXTURE).as_deref(),
            Some("sigTransform")
        );
        assert_eq!(
            find_n_function_name(PLAYER_FIXTURE).as_deref(),
            Some("nTransform")
        );
        assert_eq!(find_signature_function_name("no decipher here"), None);
    }

    #[test]
    fn executes_player_signature_and_throttle_transforms() {
        let cipher = PlayerJsCipher::new(PLAYER_FIXTURE).unwrap();
        assert_eq!(
            cipher.decipher_signature("abcdef").as_deref(),
            Some("fedabc")
        );
        assert_eq!(cipher.transform_n("abcdef").as_deref(), Some("fedcba"));
    }

    #[test]
    fn rejects_oversized_scripts_inputs_and_invalid_function_names() {
        assert!(PlayerJsCipher::new(&"x".repeat(8 * 1024 * 1024 + 1)).is_none());
        assert!(find_call_after_marker("sig||not-valid-name!()", "sig||").is_none());
        assert!(is_js_identifier("a_$9"));
        assert!(!is_js_identifier("a();evil"));
        assert!(is_js_function_path("AB.sig"));
        assert!(!is_js_function_path("AB..sig"));
    }
}
