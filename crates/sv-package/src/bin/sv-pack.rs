//! `sv-pack`: build, sign and inspect `sv.package.v1` packages.
//!
//! ```text
//! sv-pack keygen          <key-file> <public-key-file>
//! sv-pack pack            <dir> <key-file> <out.svpkg>
//! sv-pack inspect         <package.svpkg>
//! sv-pack import-template --format <baserow-json|xlsform-json> --input <file.json> --out <dir>
//!                         --package-key <org/name> --spdx <MIT|Apache-2.0|...>
//!                         [--regions global,cn] [--locales en,zh] [--version 0.1.0]
//! ```
//!
//! `<dir>` holds `sv-package.json` and a `contents/` tree. The key file is PKCS#8 and secret: it
//! is written with mode 0600 and never printed.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sv_package::{Limits, MANIFEST_NAME};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match refs.as_slice() {
        ["keygen", key, public] => keygen(key, public),
        ["pack", dir, key, out] => pack(dir, key, out),
        ["inspect", pkg] => inspect(pkg),
        ["import-template", rest @ ..] => import_template_cmd(rest),
        _ => Err(
            "usage: sv-pack keygen <key-file> <public-key-file> | pack <dir> <key-file> <out> | inspect <package> | import-template --format <baserow-json|xlsform-json> --input <file> --out <dir> --package-key <org/name> --spdx <license> [--regions global,cn] [--locales en,zh] [--version 0.1.0]"
                .into(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sv-pack: {e}");
            ExitCode::FAILURE
        }
    }
}

fn io<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

fn keygen(key_path: &str, public_path: &str) -> Result<(), String> {
    let pkcs8 = sv_package::generate_pkcs8().map_err(|e| e.to_string())?;
    let pair = sv_package::keypair_from_pkcs8(&pkcs8).map_err(|e| e.to_string())?;
    let public = sv_package::public_key(&pair);
    write_secret(Path::new(key_path), &pkcs8)?;
    fs::write(public_path, format!("{}\n", URL_SAFE_NO_PAD.encode(&public))).map_err(io("write public key"))?;
    println!("key_id {}", sv_package::key_id(&public));
    Ok(())
}

fn write_secret(path: &Path, data: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut f = options.open(path).map_err(io("create key file"))?;
    f.write_all(data).map_err(io("write key file"))
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(io("read dir"))? {
        let entry = entry.map_err(io("read dir"))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(io("file type"))?;
        if kind.is_symlink() {
            return Err(format!("symlink refused: {}", path.display()));
        }
        if kind.is_dir() {
            collect(root, &path, out)?;
        } else if kind.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(io("path"))?
                .to_str()
                .ok_or("non-UTF-8 path")?
                .replace('\\', "/");
            out.insert(rel, fs::read(&path).map_err(io("read file"))?);
        }
    }
    Ok(())
}

fn pack(dir: &str, key_path: &str, out: &str) -> Result<(), String> {
    let root = Path::new(dir);
    let manifest = sv_package::parse_manifest(&fs::read(root.join(MANIFEST_NAME)).map_err(io("read manifest"))?)
        .map_err(|e| e.to_string())?;
    let mut contents = BTreeMap::new();
    for subdir in ["contents", "locales"] {
        let dir_path = root.join(subdir);
        match fs::symlink_metadata(&dir_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("symlink refused: {}", dir_path.display()));
                }
                if meta.is_dir() {
                    collect(root, &dir_path, &mut contents)?;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("stat {}: {err}", dir_path.display())),
        }
    }
    let pair =
        sv_package::keypair_from_pkcs8(&fs::read(key_path).map_err(io("read key"))?).map_err(|e| e.to_string())?;
    let bytes = sv_package::pack(manifest, &contents, &pair).map_err(|e| e.to_string())?;
    fs::write(out, &bytes).map_err(io("write package"))?;
    let pkg = sv_package::unpack(&bytes, &Limits::default()).map_err(|e| e.to_string())?;
    println!("digest {}", pkg.digest);
    println!("blob_digest {}", pkg.blob_digest);
    Ok(())
}

fn inspect(path: &str) -> Result<(), String> {
    let bytes = fs::read(path).map_err(io("read package"))?;
    let pkg = sv_package::unpack(&bytes, &Limits::default()).map_err(|e| e.to_string())?;
    println!("id {}", pkg.manifest.id);
    println!("version {}", pkg.manifest.version);
    println!("key_id {}", pkg.manifest.publisher.key_id);
    println!("digest {}", pkg.digest);
    println!("blob_digest {}", pkg.blob_digest);
    println!("files {}", pkg.files.len());
    println!("signature not verified (no key registry here)");
    Ok(())
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn import_template_cmd(args: &[&str]) -> Result<(), String> {
    let mut format: Option<&str> = None;
    let mut input: Option<&str> = None;
    let mut out: Option<&str> = None;
    let mut package_key: Option<&str> = None;
    let mut spdx: Option<String> = None;
    let mut regions: Option<Vec<String>> = None;
    let mut locales: Option<Vec<String>> = None;
    let mut version = "0.1.0".to_owned();

    let mut iter = args.iter().copied();
    while let Some(flag) = iter.next() {
        let mut next_val = || iter.next().ok_or_else(|| format!("missing value for {flag}"));
        match flag {
            "--format" => format = Some(next_val()?),
            "--input" => input = Some(next_val()?),
            "--out" => out = Some(next_val()?),
            "--package-key" => package_key = Some(next_val()?),
            "--spdx" => spdx = Some(next_val()?.to_owned()),
            "--regions" => regions = Some(split_csv(next_val()?)),
            "--locales" => locales = Some(split_csv(next_val()?)),
            "--version" => next_val()?.clone_into(&mut version),
            other => return Err(format!("unknown flag `{other}`")),
        }
    }

    let format = sv_package::TemplateFormat::parse(format.ok_or("missing required flag --format")?)
        .map_err(|e| e.to_string())?;
    let input_path = Path::new(input.ok_or("missing required flag --input")?);
    let out_dir = Path::new(out.ok_or("missing required flag --out")?);
    let package_key = package_key.ok_or("missing required flag --package-key")?;

    let mut options = sv_package::ImportOptions::new(format, package_key, spdx);
    options.version = version;
    if let Some(r) = regions {
        options.regions = r;
    }
    if let Some(l) = locales {
        options.locales = l;
    }

    let imported = sv_package::import_template_to_dir(input_path, out_dir, &options).map_err(|e| e.to_string())?;
    println!("package {package_key}");
    println!("license {}", imported.license);
    println!("forms {}", imported.form_keys.join(","));
    println!("regions {}", imported.regions.join(","));
    println!("locales {}", imported.locales.join(","));
    println!("out {}", out_dir.display());
    Ok(())
}
