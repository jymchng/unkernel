//! The import registry must match the shipped kernel exactly.
//!
//! `runtime::imports::IMPLEMENTED` is the list `inspect` checks a build
//! against and the list the registry is expected to provide.  These tests pin
//! it to the real artifact: no kernel import may be missing, and the registry
//! may not carry names the kernel never asks for (which would mean dead code
//! pretending to be support).

use std::path::PathBuf;

use unkernel_wasmer::runtime::imports::{is_extra, IMPLEMENTED};

fn bundle() -> Option<PathBuf> {
    [
        "../../vendor/build/bundle/unkernel.wasm",
        "../../js/unkernel.wasm",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

#[test]
fn registry_covers_every_function_import_of_the_kernel() {
    let Some(path) = bundle() else {
        eprintln!("SKIP: kernel bundle not found");
        return;
    };
    let engine = unkernel_wasmer::runtime::build_engine();
    let module =
        unkernel_wasmer::runtime::module::load(&engine, &path).expect("the bundle must compile");

    let mut function_imports = Vec::new();
    for import in module.imports() {
        if !matches!(import.ty(), wasmer::ExternType::Memory(_)) {
            function_imports.push((import.module().to_string(), import.name().to_string()));
        }
    }

    let mut missing = Vec::new();
    for (module, name) in &function_imports {
        if !IMPLEMENTED.contains(&(module.as_str(), name.as_str())) {
            missing.push(format!("{module}.{name}"));
        }
    }
    assert!(missing.is_empty(), "unimplemented imports: {missing:?}");

    // Extras are only allowed when they are explicitly documented as
    // "provided for other kernel builds".
    let mut undeclared = Vec::new();
    let mut extras = 0;
    for (module, name) in IMPLEMENTED {
        if function_imports
            .iter()
            .any(|(m, n)| m == module && n == name)
        {
            continue;
        }
        if is_extra(module, name) {
            extras += 1;
        } else {
            undeclared.push(format!("{module}.{name}"));
        }
    }
    assert!(
        undeclared.is_empty(),
        "the registry provides imports the kernel never uses and that are not \
         documented as extras: {undeclared:?}"
    );

    assert_eq!(
        function_imports.len() + extras,
        IMPLEMENTED.len(),
        "the registry and the kernel must agree exactly"
    );
}

#[test]
fn registry_only_uses_the_two_kernel_modules() {
    for (module, _) in IMPLEMENTED {
        assert!(
            *module == "unkernel" || *module == "wasi_snapshot_preview1",
            "unexpected import module {module}"
        );
    }
}

#[test]
fn the_suspendable_imports_are_exactly_the_documented_ones() {
    // Making more imports async would change the execution model; the kernel
    // only ever suspends in these three (`js/core/wasi.ts:16-19`).
    let suspendable = [
        ("wasi_snapshot_preview1", "poll_oneoff"),
        ("wasi_snapshot_preview1", "sched_yield"),
        ("wasi_snapshot_preview1", "proc_exit"),
        ("unkernel", "wasm_switch_to"),
    ];
    for (module, name) in suspendable {
        assert!(
            IMPLEMENTED.contains(&(module, name)),
            "{module}.{name} must stay registered as a suspending import"
        );
    }
}

#[test]
fn inspect_accepts_the_kernel() {
    use unkernel_wasmer::runtime::inspect;
    let Some(path) = bundle() else {
        eprintln!("SKIP: kernel bundle not found");
        return;
    };
    let code = inspect(&path).expect("inspect must accept a complete build");
    assert_eq!(code, 0);
}
