use std::{env, path::Path, process::Command};

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|err| format!("{command:?} 실행 실패: {err}"))?;
    if !status.success() {
        return Err(format!("{command:?} 실패 ({status})"));
    }
    Ok(())
}

fn bindings(name: &str) -> Command {
    let mut command = Command::new("tools/bin/wasm-bindgen");
    command
        .args([
            "--target",
            "web",
            "--out-dir",
            "public/pkg",
            "--out-name",
            name,
        ])
        .arg(format!(
            "target/wasm32-unknown-unknown/release/ai_{name}.wasm"
        ));
    command
}

fn main() -> Result<(), String> {
    if !env::args_os().skip(1).eq(["build-web"]) {
        return Err("사용법: cargo +1.100.1 run -p xtask -- build-web".into());
    }
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .map_err(|err| format!("워크스페이스 이동 실패: {err}"))?;
    run(Command::new(env!("CARGO")).args([
        "build",
        "--manifest-path",
        "crates/xtask/Cargo.toml",
        "--release",
        "--target",
        "wasm32-unknown-unknown",
        "--target-dir",
        "target",
        "-j1",
        "-p",
        "ai-web",
        "-p",
        "ai-inspector",
    ]))?;
    for name in ["web", "inspector"] {
        run(&mut bindings(name))?;
    }
    Ok(())
}

#[test]
fn browser_outputs_use_distinct_wasm_inputs() {
    for (name, file) in [("web", "ai_web.wasm"), ("inspector", "ai_inspector.wasm")] {
        let command = bindings(name);
        assert!(command.get_args().eq([
            "--target",
            "web",
            "--out-dir",
            "public/pkg",
            "--out-name",
            name,
            &format!("target/wasm32-unknown-unknown/release/{file}"),
        ]));
    }
}
