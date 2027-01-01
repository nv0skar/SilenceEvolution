// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use std::env::var;
use std::path::PathBuf;
use std::process::Command;

/// The admin panel's folder (the `nv0skar/silence_admin` submodule).
const FRONTEND_DIR: &str = "./frontend";

fn main() {
    println!("cargo::rerun-if-changed={}", FRONTEND_DIR);

    let path = PathBuf::from("./target/frontend");

    let profile = var("PROFILE").unwrap_or_default();

    if !path.exists() || path.is_empty() || profile.to_lowercase() == "release" {
        let frontend_dir = PathBuf::from(FRONTEND_DIR);

        assert!(
            frontend_dir.join("package.json").exists(),
            "The admin panel's submodule is missing. HINT: run `git submodule update --init`."
        );

        // Install the admin panel's dependencies if they're missing.
        if !frontend_dir.join("node_modules").exists() {
            let install_frontend = Command::new("bun")
                .arg("install")
                .current_dir(&frontend_dir)
                .status()
                .expect("Cannot invoke frontend install process.");

            assert!(install_frontend.success(), "Frontend install failed.");
        }

        let build_frontend = Command::new("bun")
            .arg("run")
            .arg("build")
            .current_dir(&frontend_dir)
            .status()
            .expect("Cannot invoke frontend build process.");

        assert!(build_frontend.success(), "Frontend build failed.");
    } else {
        println!("cargo::warning=Skipping frontend building.")
    }
}
