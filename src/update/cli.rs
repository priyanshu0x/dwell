//! `dwell update ...` and `dwell version`. Like `dwell widget`, every
//! command can answer in JSON; exit codes are 0 fine, 1 failed or nothing
//! to do because updates are not configured, 2 usage error.

use super::{fetch, sign, version};
use serde_json::{json, Value as Json};
use std::path::PathBuf;

const USAGE: &str = "\
dwell update - check for and install new versions of Dwell

  dwell update check [--json] [--prerelease]
      Ask GitHub for a newer release. Sends only \"Dwell/<version>\" as its user agent.
  dwell update install [--json] [--prerelease]
      Download, verify and install it. A running Dwell installs it itself
      (when the dashboard is hidden and no focus round runs) and restarts.

  Release tools (for whoever publishes Dwell; see docs/updates.md in
  https://github.com/priyanshu0x/dwell):
  dwell update keygen --out <private key file>
  dwell update sign --key <private key file> --version <x.y.z> <exe> [--out <exe>.sig]
  dwell update verify <exe> <sig> [--pubkey <base64>]

  dwell version [--json]
Exit codes: 0 ok, 1 failed, 2 usage error.
";

#[derive(Default)]
struct Args {
    command: String,
    positional: Vec<String>,
    json: bool,
    prerelease: bool,
    out: Option<PathBuf>,
    key: Option<PathBuf>,
    version: Option<String>,
    pubkey: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = |flag: &str| iter.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--json" => parsed.json = true,
            "--prerelease" => parsed.prerelease = true,
            "--out" => parsed.out = Some(PathBuf::from(value("--out")?)),
            "--key" => parsed.key = Some(PathBuf::from(value("--key")?)),
            "--version" => parsed.version = Some(value("--version")?),
            "--pubkey" => parsed.pubkey = Some(value("--pubkey")?),
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ if parsed.command.is_empty() => parsed.command = arg.to_lowercase(),
            _ => parsed.positional.push(arg.clone()),
        }
    }
    Ok(parsed)
}

struct Out {
    json: bool,
    text: String,
}

impl Out {
    fn emit(&mut self, value: Json, line: impl AsRef<str>) {
        if self.json {
            self.text.push_str(&crate::custom::cli::ascii_json(&serde_json::to_string_pretty(&value).unwrap_or_default()));
        } else {
            self.text.push_str(line.as_ref());
        }
        self.text.push('\n');
    }
}

/// `dwell version [--json]`; also the new exe's smoke test before a swap.
pub fn version_main(args: &[String]) -> i32 {
    crate::custom::cli::attach_console();
    let json = args.iter().any(|arg| arg == "--json");
    let text = if json {
        json!({ "ok": true, "version": version::current() }).to_string()
    } else if let Some(commit) = option_env!("DWELL_COMMIT") {
        format!("Dwell {}\n  commit: {commit}\n  branch: {}", version::current(), option_env!("DWELL_BRANCH").unwrap_or("detached"))
    } else {
        format!("Dwell {}", version::current())
    };
    crate::say(&text);
    crate::say("\n");
    0
}

pub fn main(args: &[String]) -> i32 {
    crate::custom::cli::attach_console();
    let args = match parse(args) {
        Ok(args) => args,
        Err(why) => {
            crate::complain(&format!("dwell update: {why}\n\n{USAGE}\n"));
            return 2;
        }
    };
    let mut out = Out { json: args.json, text: String::new() };
    let code = match args.command.as_str() {
        "check" => check(&args, &mut out),
        "install" => install(&args, &mut out),
        "keygen" => keygen(&args, &mut out),
        "sign" => sign_exe(&args, &mut out),
        "verify" => verify(&args, &mut out),
        "" | "help" | "-h" | "--help" => {
            out.text.push_str(USAGE);
            0
        }
        other => {
            out.emit(json!({ "ok": false, "error": format!("unknown command \"{other}\"") }), format!("dwell update: unknown command \"{other}\"\n\n{USAGE}"));
            2
        }
    };
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out.text.as_bytes());
    let _ = stdout.flush();
    code
}

fn failure(out: &mut Out, error: &fetch::CheckError) -> i32 {
    let configured = *error != fetch::CheckError::NotConfigured;
    out.emit(json!({ "ok": false, "configured": configured, "current": version::current(), "error": error.message() }), error.message());
    1
}

fn check(args: &Args, out: &mut Out) -> i32 {
    match fetch::check(args.prerelease) {
        Ok(Some(offer)) => {
            out.emit(
                json!({ "ok": true, "configured": true, "current": version::current(), "available": true, "version": offer.version.to_string(), "notes": offer.notes, "size": offer.exe_size }),
                format!("Dwell {} is available (this is {}).\n{}", offer.version, version::current(), offer.notes),
            );
            0
        }
        Ok(None) => {
            out.emit(json!({ "ok": true, "configured": true, "current": version::current(), "available": false }), format!("Dwell {} is up to date.", version::current()));
            0
        }
        Err(error) => failure(out, &error),
    }
}

fn install(args: &Args, out: &mut Out) -> i32 {
    let offer = match fetch::check(args.prerelease) {
        Ok(Some(offer)) => offer,
        Ok(None) => {
            out.emit(json!({ "ok": true, "current": version::current(), "installed": false, "reason": "up to date" }), format!("Dwell {} is up to date.", version::current()));
            return 0;
        }
        Err(error) => return failure(out, &error),
    };
    let data_dir = crate::settings::store::data_dir();
    let staged = match fetch::download(&offer, &data_dir, &|_, _| {}) {
        Ok(staged) => staged,
        Err(why) => {
            out.emit(json!({ "ok": false, "current": version::current(), "version": offer.version.to_string(), "error": why }), format!("The update wasn't installed: {why}"));
            return 1;
        }
    };
    if crate::win::daemon_running() {
        crate::win::signal_update();
        out.emit(
            json!({ "ok": true, "current": version::current(), "version": staged.statement.version, "verified": true, "handedTo": "running Dwell", "note": "it installs when the dashboard is hidden and no focus round runs, then restarts" }),
            format!("Dwell {} is downloaded and verified; the running Dwell installs it and restarts.", staged.statement.version),
        );
        return 0;
    }
    match super::install_staged(&staged, &data_dir) {
        Ok(()) => {
            out.emit(
                json!({ "ok": true, "from": version::current(), "installed": staged.statement.version, "verified": true, "note": "the next start runs it on trial and rolls back if it fails" }),
                format!("Installed Dwell {} (was {}). Start Dwell to run it.", staged.statement.version, version::current()),
            );
            0
        }
        Err(why) => {
            out.emit(json!({ "ok": false, "current": version::current(), "version": staged.statement.version, "error": why }), format!("The update wasn't installed: {why}"));
            1
        }
    }
}

fn keygen(args: &Args, out: &mut Out) -> i32 {
    let Some(path) = &args.out else {
        out.emit(json!({ "ok": false, "error": "--out <file> is required" }), "dwell update keygen: --out <private key file> is required");
        return 2;
    };
    if path.exists() {
        out.emit(json!({ "ok": false, "error": "the key file exists; refusing to overwrite it" }), format!("{} exists; refusing to overwrite a signing key.", path.display()));
        return 1;
    }
    let (private, public) = match sign::keygen() {
        Ok(pair) => pair,
        Err(why) => {
            out.emit(json!({ "ok": false, "error": why }), why);
            return 1;
        }
    };
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(path).and_then(|mut file| {
        use std::io::Write;
        file.write_all(private.as_bytes())
    });
    if let Err(error) = written {
        out.emit(json!({ "ok": false, "error": error.to_string() }), format!("couldn't write {}: {error}", path.display()));
        return 1;
    }
    out.emit(
        json!({ "ok": true, "privateKey": path.display().to_string(), "publicKey": public }),
        format!("Private key: {}\nKeep it secret and out of the repository; back it up.\nPublic key (paste into TRUSTED_KEYS in src/update/sign.rs):\n{public}", path.display()),
    );
    0
}

fn sign_exe(args: &Args, out: &mut Out) -> i32 {
    let (Some(key), Some(target), Some(version)) = (&args.key, args.positional.first(), &args.version) else {
        out.emit(json!({ "ok": false, "error": "usage: sign --key <file> --version <x.y.z> <exe>" }), USAGE);
        return 2;
    };
    if super::version::Version::parse(version).is_none() {
        out.emit(json!({ "ok": false, "error": "--version is not a semantic version" }), "--version must look like 1.2.3");
        return 2;
    }
    let result = std::fs::read_to_string(key).map_err(|error| format!("couldn't read the key: {error}")).and_then(|text| sign::read_key(&text)).and_then(|pair| {
        let exe = PathBuf::from(target);
        let (size, sha256) = sign::digest_file(&exe)?;
        let text = sign::sign(&sign::Statement { version: version.trim_start_matches('v').to_string(), size, sha256: sha256.clone() }, &pair);
        let sig = args.out.clone().unwrap_or_else(|| PathBuf::from(format!("{}.sig", exe.display())));
        std::fs::write(&sig, text).map_err(|error| format!("couldn't write {}: {error}", sig.display()))?;
        Ok((sig, size, sha256, sign::public_key_text(&pair)))
    });
    match result {
        Ok((sig, size, sha256, public)) => {
            out.emit(
                json!({ "ok": true, "signature": sig.display().to_string(), "size": size, "sha256": sha256, "publicKey": public }),
                format!("Signed {target}\n  {}\n  sha256 {sha256}, {size} bytes, key {public}", sig.display()),
            );
            0
        }
        Err(why) => {
            out.emit(json!({ "ok": false, "error": why }), why);
            1
        }
    }
}

fn verify(args: &Args, out: &mut Out) -> i32 {
    let (Some(exe), Some(sig)) = (args.positional.first(), args.positional.get(1)) else {
        out.emit(json!({ "ok": false, "error": "usage: verify <exe> <sig>" }), USAGE);
        return 2;
    };
    let keys = match &args.pubkey {
        Some(text) => sign::decode_base64(text).ok().and_then(|bytes| ed25519_compact::PublicKey::from_slice(&bytes).ok()).into_iter().collect(),
        None => sign::trusted_keys(),
    };
    let result = std::fs::read_to_string(sig).map_err(|error| format!("couldn't read {sig}: {error}")).and_then(|text| sign::verify(&text, &keys)).and_then(|statement| {
        let (size, sha256) = sign::digest_file(&PathBuf::from(exe))?;
        if size != statement.size || sha256 != statement.sha256 {
            return Err("the file doesn't match the signature".to_string());
        }
        Ok(statement)
    });
    match result {
        Ok(statement) => {
            out.emit(json!({ "ok": true, "version": statement.version, "size": statement.size, "sha256": statement.sha256 }), format!("OK: {exe} is Dwell {} as signed.", statement.version));
            0
        }
        Err(why) => {
            out.emit(json!({ "ok": false, "error": why }), format!("NOT OK: {why}"));
            1
        }
    }
}
