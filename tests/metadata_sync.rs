#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "RCA-SCOPE-4: tests may unwrap, expect and index"
)]
//! Keeps `llms.json`, `llms.txt`, `Cargo.toml`, and `src/lib.rs` in agreement without
//! network access or running external binaries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// What CONTRIBUTING.md and `bin/llvm-cov` count is what there is.
#[test]
fn contributing_names_every_fuzz_target_and_counts_the_packages() {
    let root = repo_root();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    let contributing = read("CONTRIBUTING.md");
    let targets: BTreeSet<String> = std::fs::read_dir(root.join("fuzz/fuzz_targets"))
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".rs").map(str::to_string)
        })
        .collect();
    let count = format!("each of the {} targets", targets.len());
    assert!(contributing.contains(&count), "CONTRIBUTING.md: {count}");
    for target in &targets {
        assert!(
            contributing.contains(&format!("`{target}`")),
            "CONTRIBUTING.md does not name the fuzz target {target}"
        );
    }
    // `axa`, and each crate under `crates/`.
    let subcrates = std::fs::read_dir(root.join("crates"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().join("Cargo.toml").is_file())
        .count();
    let packages = subcrates.checked_add(1).unwrap();
    for (path, words) in [
        ("CONTRIBUTING.md", "workspace\n  packages"),
        ("bin/llvm-cov", "workspace\n# packages"),
    ] {
        let phrase = format!("all {packages} {words}");
        assert!(read(path).contains(&phrase), "{path}: {phrase:?}");
    }
}

/// Extract the `package.name` and `package.version` from a Cargo manifest string using
/// simple line parsing so this integration test adds zero dependencies.
fn manifest_name_version(toml: &str) -> (String, String) {
    let mut in_package = false;
    let mut name = None;
    let mut version = None;
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            name = Some(val.trim().trim_matches('"').to_string());
        } else if let Some(rest) = line.strip_prefix("version")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && val.trim_start().starts_with('"')
        {
            version = Some(val.trim().trim_matches('"').to_string());
        }
    }
    (
        name.expect("manifest must have [package] name"),
        version.expect("manifest must have [package] version"),
    )
}

/// Extract non-`default` feature keys from the root `Cargo.toml` `[features]` table.
fn cargo_features(toml: &str) -> BTreeSet<String> {
    let mut in_features = false;
    let mut features = BTreeSet::new();
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_features = line == "[features]";
            continue;
        }
        if !in_features || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, _)) = line.split_once('=') {
            let key = key.trim();
            if key != "default" {
                features.insert(key.to_string());
            }
        }
    }
    features
}

#[test]
fn metadata_matches_manifests_and_lib() {
    let root = repo_root();
    let llms_json_raw = std::fs::read_to_string(root.join("llms.json")).unwrap();
    let llms: serde_json::Value = serde_json::from_str(&llms_json_raw).unwrap();
    let llms_txt = std::fs::read_to_string(root.join("llms.txt")).unwrap();
    let lib_rs = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let cargo_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();

    assert_eq!(llms["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));

    let mut json_crates = BTreeMap::new();
    for entry in llms["crates"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap().to_string();
        let version = entry["version"].as_str().unwrap().to_string();
        assert!(
            json_crates.insert(name.clone(), version).is_none(),
            "duplicate crate in llms.json: {name}"
        );
    }

    let mut actual_crates = BTreeSet::new();
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let path = entry.unwrap().path().join("Cargo.toml");
        if !path.is_file() {
            continue;
        }
        let manifest = std::fs::read_to_string(&path).unwrap();
        let (name, version) = manifest_name_version(&manifest);
        actual_crates.insert(name.clone());
        assert_eq!(
            json_crates.get(&name),
            Some(&version),
            "crate {name} version mismatch in llms.json"
        );
    }
    assert_eq!(
        json_crates.keys().cloned().collect::<BTreeSet<_>>(),
        actual_crates
    );

    let features = cargo_features(&cargo_toml);
    let json_features: BTreeSet<String> = llms["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(json_features, features);

    for feature in &features {
        assert!(
            lib_rs.contains(&format!("`{feature}`")),
            "feature `{feature}` missing from src/lib.rs docs"
        );
        assert!(
            llms_txt.contains(feature),
            "feature `{feature}` missing from llms.txt"
        );
    }

    let json_modules: BTreeSet<String> = llms["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect();
    for line in lib_rs.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("pub mod ")
            && let Some(module) = rest.strip_suffix(';')
        {
            assert!(
                json_modules.contains(module),
                "public module `{module}` missing from llms.json"
            );
        }
    }
}

/// Whether a crate's name marks it as cryptographic.
fn looks_cryptographic(name: &str) -> bool {
    const MARKERS: &[&str] = &[
        "aes",
        "aead",
        "argon",
        "bcrypt",
        "blake",
        "chacha",
        "cipher",
        "crypto",
        "curve25519",
        "digest",
        "ecdsa",
        "ed25519",
        "elliptic",
        "ghash",
        "hkdf",
        "hmac",
        "jsonwebtoken",
        "openssl",
        "p256",
        "p384",
        "paseto",
        "pbkdf",
        "poly1305",
        "polyval",
        "rsa",
        "rustls",
        "scrypt",
        "sha1",
        "sha2",
        "sha3",
        "signature",
        "subtle",
        "tls",
        "webpki",
        "x25519",
        "zeroize",
    ];
    name == "ring"
        || name == "md-5"
        || name.starts_with("aws-lc")
        || name
            .split(['-', '_'])
            .any(|part| MARKERS.iter().any(|marker| part.starts_with(marker)))
}

/// The inventory cannot go stale: a cryptographic crate in the build is named in it.
#[test]
fn every_cryptographic_crate_is_in_the_inventory() {
    let root = repo_root();
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let inventory =
        std::fs::read_to_string(root.join("help/post-quantum-cryptography/index.md")).unwrap();
    let missing: BTreeSet<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        // Axa's own crates are what the inventory describes.
        .filter(|name| !name.starts_with("axa"))
        .filter(|name| looks_cryptographic(name))
        .filter(|name| !inventory.contains(&format!("`{name}`")))
        .collect();
    assert!(
        missing.is_empty(),
        "add to help/post-quantum-cryptography: {missing:?}"
    );
}

/// Recursively collect files with `extension` under `dir`, skipping any directory where
/// `skip_dir(path)` returns true before descending.
fn collect_files(
    dir: &Path,
    extension: &str,
    skip_dir: &impl Fn(&Path) -> bool,
    out: &mut Vec<std::path::PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if !skip_dir(&path) {
                collect_files(&path, extension, skip_dir, out);
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some(extension) {
            out.push(path);
        }
    }
}

/// Collect the names of the test functions in `source`: each `fn` that follows a `#[test]`,
/// or an attribute such as `#[tokio::test(..)]`, with no other `fn` between.
fn collect_test_names(source: &str, out: &mut BTreeSet<String>) {
    let mut marked = false;
    for line in source.lines() {
        let line = line.trim();
        if line.starts_with("#[test]")
            || (line.starts_with("#[") && line.contains("::test") && !line.starts_with("#[cfg"))
        {
            marked = true;
        } else if marked && !line.starts_with("//") {
            let mut names = BTreeSet::new();
            collect_fn_names(line, &mut names);
            marked = names.is_empty();
            out.extend(names);
        }
    }
}

/// Collect Rust `fn <ident>` names from a source string without slicing or regexes.
fn collect_fn_names(source: &str, out: &mut BTreeSet<String>) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0_usize;
    while i < len {
        let at_word_start = i.checked_sub(1).is_none_or(|prev| {
            !bytes
                .get(prev)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        });
        if at_word_start
            && bytes.get(i) == Some(&b'f')
            && i.checked_add(1).and_then(|k| bytes.get(k)) == Some(&b'n')
            && i.checked_add(2)
                .and_then(|k| bytes.get(k))
                .is_some_and(u8::is_ascii_whitespace)
            && let Some(mut j) = i.checked_add(3)
        {
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                let Some(next) = j.checked_add(1) else {
                    break;
                };
                j = next;
            }
            let mut name = String::new();
            while let Some(&b) = bytes.get(j)
                && (b.is_ascii_alphanumeric() || b == b'_')
            {
                name.push(char::from(b));
                let Some(next) = j.checked_add(1) else {
                    break;
                };
                j = next;
            }
            if !name.is_empty() {
                out.insert(name);
                i = j;
                continue;
            }
        }
        let Some(next) = i.checked_add(1) else {
            break;
        };
        i = next;
    }
}

fn is_requirement_id(cell: &str) -> bool {
    let Some((prefix, digits)) = cell.trim().split_once('-') else {
        return false;
    };
    (2..=5).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_uppercase())
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

#[test]
fn spec_requirement_tests_exist_in_tree() {
    let root = repo_root();
    let mut rs_files = Vec::new();
    for dir in ["src", "tests", "crates", "examples", "templates"] {
        let path = root.join(dir);
        if path.is_dir() {
            collect_files(
                &path,
                "rs",
                &|p| p.file_name().is_some_and(|n| n == "target"),
                &mut rs_files,
            );
        }
    }

    let mut fn_names = BTreeSet::new();
    for path in rs_files {
        let source = std::fs::read_to_string(&path).unwrap();
        collect_test_names(&source, &mut fn_names);
    }

    let mut seen_ids = BTreeMap::new();
    let mut duplicate_ids = Vec::new();
    let mut missing = Vec::new();
    let mut checked = 0_usize;
    for spec_rel in ["spec/index.md", "spec/health/index.md"] {
        let content = std::fs::read_to_string(root.join(spec_rel)).unwrap();
        for (line_idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            let Some(inner) = trimmed.strip_prefix('|').and_then(|s| s.strip_suffix('|')) else {
                continue;
            };
            let mut cols = inner.split('|').map(str::trim);
            let Some(req_id) = cols.next().filter(|id| is_requirement_id(id)) else {
                continue;
            };
            let where_at = format!("{spec_rel}:{}", line_idx.checked_add(1).unwrap());
            if let Some(first_at) = seen_ids.insert(req_id.to_string(), where_at.clone()) {
                duplicate_ids.push(format!("{req_id} at {first_at} and {where_at}"));
            }
            let Some(test_col) = cols.next_back() else {
                continue;
            };
            let mut rest = test_col;
            while let Some((_, after_open)) = rest.split_once('`')
                && let Some((span, after_close)) = after_open.split_once('`')
            {
                rest = after_close;
                let leaf = span.rsplit("::").next().unwrap_or(span).trim();
                if leaf.contains('_')
                    && leaf.starts_with(|c: char| c.is_ascii_lowercase())
                    && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && leaf != "compile_fail"
                    && leaf != "cli_exit"
                {
                    checked = checked.checked_add(1).unwrap();
                    if !fn_names.contains(leaf) {
                        missing.push(format!("{spec_rel}: {req_id} -> {leaf}"));
                    }
                }
            }
        }
    }

    assert!(
        duplicate_ids.is_empty(),
        "duplicate spec requirement IDs:\n{}",
        duplicate_ids.join("\n")
    );
    assert!(
        checked > 1000,
        "unexpectedly small spec test count: {checked}"
    );
    assert!(
        missing.is_empty(),
        "spec names with no test function:\n{}",
        missing.join("\n")
    );
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, after_open)) = rest.split_once('`') {
        out.push_str(before);
        if let Some((_, after_close)) = after_open.split_once('`') {
            rest = after_close;
        } else {
            out.push('`');
            out.push_str(after_open);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Each Rust listing of a page, which is a fence marked `rust` alone. One marked
/// `rust,ignore` is a fragment, and is left out.
fn rust_listings(page: &str) -> Vec<String> {
    let mut listings = Vec::new();
    let mut listing: Option<String> = None;
    for line in page.lines() {
        match listing.as_mut() {
            Some(text) if line == "```" => {
                listings.push(std::mem::take(text));
                listing = None;
            }
            Some(text) => {
                text.push_str(line);
                text.push('\n');
            }
            None if line == "```rust" => listing = Some(String::new()),
            None => {}
        }
    }
    listings
}

/// The quick start is what a newcomer types first, so each of its Rust listings is a
/// run of lines from an example that CI builds, lints, and tests. A listing marked
/// `rust,ignore` is a fragment, and is not checked.
#[test]
fn quickstart_listings_are_copied_from_the_basic_service_example() {
    let root = repo_root();
    let guide = std::fs::read_to_string(root.join("docs/quickstart/index.md")).unwrap();
    let example = std::fs::read_to_string(root.join("examples/basic-service/src/main.rs")).unwrap();
    let listings = rust_listings(&guide);

    assert!(
        listings.len() >= 6,
        "the quick start has {} checked Rust listings, and should have its imports, \
         handlers, routes, settings, main, and tests",
        listings.len()
    );
    for text in &listings {
        assert!(
            example.contains(text.as_str()),
            "this quick start listing is not in examples/basic-service/src/main.rs:\n{text}"
        );
    }
    let all = listings.concat();
    for needed in ["async fn main()", "fn routes()", "#[tokio::test]"] {
        assert!(all.contains(needed), "the quick start lost {needed}");
    }
}

/// The tutorial reads through the to-do example, so each of its Rust listings is a run
/// of lines from that example, which CI tests against a real Postgres, and its one SQL
/// listing is the example's migration.
#[test]
fn tutorial_listings_are_copied_from_the_todo_api_example() {
    let root = repo_root();
    let tutorial = std::fs::read_to_string(root.join("docs/tutorial/index.md")).unwrap();
    let example = std::fs::read_to_string(root.join("examples/todo-api/src/main.rs")).unwrap();
    let listings = rust_listings(&tutorial);

    assert!(
        listings.len() >= 8,
        "the tutorial has {} checked Rust listings, and should have its settings, \
         migrations, types, handlers, routes, main, and a test",
        listings.len()
    );
    for text in &listings {
        assert!(
            example.contains(text.as_str()),
            "this tutorial listing is not in examples/todo-api/src/main.rs:\n{text}"
        );
    }
    let all = listings.concat();
    for needed in ["async fn run()", "fn routes()", "#[tokio::test]"] {
        assert!(all.contains(needed), "the tutorial lost {needed}");
    }

    let migration = std::fs::read_to_string(
        root.join("examples/todo-api/migrations/20261111150000_create_todos.sql"),
    )
    .unwrap();
    assert!(
        tutorial.contains(migration.trim()),
        "the tutorial's table is not the example's migration"
    );
}

/// Three guides show a whole service whose behaviour is the point, so each listing is a
/// file the tests beside it run, word for word.
#[test]
fn guide_listings_are_the_services_the_tests_run() {
    let root = repo_root();
    for (page, service) in [
        (
            "help/security-checklist/index.md",
            "tests/response_policy/service.rs",
        ),
        (
            "help/idempotency-keys/index.md",
            "tests/idempotency/one_time.rs",
        ),
        ("docs/examples/index.md", "tests/field_budget/service.rs"),
    ] {
        let listings = rust_listings(&std::fs::read_to_string(root.join(page)).unwrap());
        let tested = std::fs::read_to_string(root.join(service)).unwrap();
        assert!(
            listings.contains(&tested),
            "{page} has no listing that is {service}, word for word"
        );
    }
}

/// An operator sets a service up from the configuration page, so every variable that
/// `Config::settings` reports, which is every one `check` prints, is named on it.
#[test]
fn the_skill_names_functions_that_exist() {
    let root = repo_root();
    let skill = std::fs::read_to_string(root.join("skill/axa-skill/SKILL.md")).unwrap();
    for (kind, source) in [
        ("AuditLog", "crates/axa-audit-log/src/lib.rs"),
        ("MacKeyRing", "crates/axa-audit-log/src/lib.rs"),
        ("OidcSettings", "crates/axa-oidc-auth/src/lib.rs"),
        ("OidcVerifier", "crates/axa-oidc-auth/src/lib.rs"),
        ("KeySetSource", "crates/axa-paseto-auth/src/key_fetch.rs"),
    ] {
        let mut defined = BTreeSet::new();
        collect_fn_names(
            &std::fs::read_to_string(root.join(source)).unwrap(),
            &mut defined,
        );
        let path = format!("{kind}::");
        let named: Vec<String> = skill
            .split(&path)
            .skip(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect()
            })
            .collect();
        assert!(!named.is_empty(), "the skill names nothing of {kind}");
        for name in named {
            assert!(defined.contains(&name), "{kind}::{name} is not in {source}");
        }
    }
}

#[test]
fn every_setting_is_on_the_configuration_page() {
    use axa::{
        Environment,
        config::{Config, Defaults},
    };

    let page = std::fs::read_to_string(repo_root().join("docs/configuration/index.md")).unwrap();
    let config = Config::from_lookup(&Environment::Test, &Defaults::default(), |_| None).unwrap();
    let variables: Vec<&str> = config
        .settings()
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| {
            name.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
        .collect();
    assert!(variables.len() >= 30, "only {} variables", variables.len());
    let missing: Vec<&str> = variables
        .into_iter()
        .filter(|name| !page.contains(&format!("`{name}`")))
        .collect();
    assert!(
        missing.is_empty(),
        "docs/configuration/index.md does not name: {missing:?}"
    );
}

/// The guide for regulated services tells an assessor which requirement to read for
/// each control, so every id it cites is a row or a principle in the specification.
#[test]
fn the_regulated_services_guide_cites_only_requirements_the_spec_has() {
    let root = repo_root();
    let guide = std::fs::read_to_string(root.join("help/regulated-services/index.md")).unwrap();
    let mut spec = String::new();
    for page in ["spec/index.md", "spec/health/index.md"] {
        spec.push_str(&std::fs::read_to_string(root.join(page)).unwrap());
    }

    let mut cited = BTreeSet::new();
    for word in guide.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        let word = word.trim_matches('-');
        if is_requirement_id(word) {
            cited.insert(word.to_string());
        }
    }
    assert!(
        cited.len() >= 25,
        "the guide cites only {} requirements, so the id scan has probably broken",
        cited.len()
    );
    let missing: Vec<&String> = cited
        .iter()
        .filter(|id| !spec.contains(&format!("| {id} |")))
        .collect();
    assert!(
        missing.is_empty(),
        "help/regulated-services cites requirements the specification does not have: {missing:?}"
    );
}

/// The version each `axa = "…"` and `axa = { version = "…"` in `text` asks for, without its
/// `=`. A placeholder, such as `X.Y.Z`, is not one.
fn axa_requirements(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim_start_matches("// ");
        for part in line.split('`') {
            let Some(after) = part.strip_prefix("axa = ") else {
                continue;
            };
            let quoted = after.strip_prefix("{ version = ").unwrap_or(after);
            let Some(version) = quoted
                .strip_prefix('"')
                .and_then(|rest| rest.split('"').next())
            else {
                continue;
            };
            let version = version.trim_start_matches('=');
            if version.starts_with(|c: char| c.is_ascii_digit()) {
                found.push(version);
            }
        }
    }
    found
}

/// What a reader copies asks for this version, and so does the service template, which
/// Cargo would otherwise build against the published `axa` and not this one: a patch whose
/// version does not meet the requirement is left unused, with only a warning. The pages
/// that tell of older versions are left out.
#[test]
fn every_axa_requirement_shown_names_this_version() {
    let root = repo_root();
    let (_, version) =
        manifest_name_version(&std::fs::read_to_string(root.join("Cargo.toml")).unwrap());
    let (minor, _) = version.rsplit_once('.').unwrap();
    let skip = |path: &Path| {
        path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n == ".git" || n == "target" || n == "node_modules" || n.starts_with("upgrading-to-")
        })
    };
    let mut files = vec![root.join("templates/service-template/Cargo.toml")];
    collect_files(root, "md", &skip, &mut files);
    let history = ["CHANGELOG.md", "ROADMAP.md", "tasks.md"].map(|name| root.join(name));
    files.retain(|path| !history.contains(path));

    let mut checked = 0_usize;
    let mut stale = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        for asked in axa_requirements(&text) {
            checked += 1;
            if asked != minor && asked != version {
                stale.push(format!("{}: {asked}", path.display()));
            }
        }
    }
    assert!(stale.is_empty(), "not {version}:\n{}", stale.join("\n"));
    assert!(checked > 40, "found only {checked}: has the form changed?");
}

#[test]
fn relative_markdown_links_resolve() {
    let root = repo_root();
    let docs_dir = root.join("docs");
    let mut md_files = Vec::new();
    collect_files(
        root,
        "md",
        &|p| {
            p.file_name().is_some_and(|n| n == ".git" || n == "target")
                || p == docs_dir.join("coverage")
        },
        &mut md_files,
    );

    let mut broken = Vec::new();
    let mut checked = 0_usize;
    for md_path in md_files {
        let content = std::fs::read_to_string(&md_path).unwrap();
        let mut fence: Option<&str> = None;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if let Some(marker) = fence {
                if trimmed.starts_with(marker) {
                    fence = None;
                }
                continue;
            }
            if trimmed.starts_with("```") {
                fence = Some("```");
                continue;
            }
            if trimmed.starts_with("~~~") {
                fence = Some("~~~");
                continue;
            }

            let cleaned = strip_inline_code(line);
            let mut rest = cleaned.as_str();
            while let Some((_, after_sep)) = rest.split_once("](") {
                let Some(raw_target) = after_sep.split(')').next() else {
                    break;
                };
                rest = after_sep;
                let url = raw_target
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_matches(|c| c == '<' || c == '>');
                if url.is_empty()
                    || url.starts_with('#')
                    || url.starts_with("http://")
                    || url.starts_with("https://")
                    || url.starts_with("mailto:")
                    || url.starts_with("file://")
                    || url.starts_with("conversation://")
                {
                    continue;
                }
                let without_fragment = url.split('#').next().unwrap_or("");
                let path_part = without_fragment.split('?').next().unwrap_or("");
                if path_part.is_empty() {
                    continue;
                }
                checked = checked.checked_add(1).unwrap();
                let target = md_path.parent().unwrap().join(path_part);
                if !target.exists() {
                    let line_no = idx.checked_add(1).unwrap();
                    let rel = md_path.strip_prefix(root).unwrap_or(&md_path);
                    broken.push(format!("{}:{}: {}", rel.display(), line_no, url));
                }
            }
        }
    }

    assert!(
        checked > 200,
        "unexpectedly small markdown link count: {checked}"
    );
    assert!(
        broken.is_empty(),
        "broken relative markdown links:\n{}",
        broken.join("\n")
    );
}

#[test]
fn bin_test_ignored_covers_every_spec_database_command() {
    let root = repo_root();
    let spec = std::fs::read_to_string(root.join("spec/index.md")).unwrap();
    let out = std::process::Command::new("sh")
        .arg(root.join("bin/test-ignored"))
        .arg("--list")
        .output()
        .unwrap();
    assert!(out.status.success(), "bin/test-ignored --list failed");
    let listed: BTreeSet<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();

    let mut checked = 0_usize;
    let mut missing = Vec::new();
    for line in spec.lines() {
        let Some((_, rest)) = line.split_once("cargo test ") else {
            continue;
        };
        let cmd = format!("cargo test {}", rest.trim());
        if !cmd.contains("--ignored") || cmd.contains("# in examples/") {
            continue;
        }
        checked = checked.checked_add(1).unwrap();
        if !listed.contains(&cmd) {
            missing.push(cmd);
        }
    }
    assert!(
        checked > 20,
        "unexpectedly few spec ignored commands: {checked}"
    );
    assert!(
        missing.is_empty(),
        "bin/test-ignored is missing spec section 5 commands:\n{}",
        missing.join("\n")
    );
}

fn parse_semver_list(stdout: &[u8]) -> (BTreeSet<String>, bool) {
    let text = String::from_utf8(stdout.to_vec()).expect("bin/semver --list output must be UTF-8");
    let mut crates = BTreeSet::new();
    let mut axa = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("crates:") {
            let mut tokens = rest.split_whitespace();
            while let Some(flag) = tokens.next() {
                if flag == "-p" {
                    let pkg = tokens.next().expect("-p must be followed by crate name");
                    assert!(crates.insert(pkg.to_string()), "duplicate crate {pkg}");
                }
            }
        } else if let Some(rest) = line.strip_prefix("axa:") {
            axa = rest.trim() == "1";
        }
    }
    (crates, axa)
}

fn run_semver_list(
    root: &Path,
    shard: Option<&str>,
    base: Option<&str>,
) -> (BTreeSet<String>, bool) {
    let mut cmd = std::process::Command::new("sh");
    cmd.arg(root.join("bin/semver"))
        .arg("--list")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some(s) = shard {
        cmd.arg("--shard").arg(s);
    }
    if let Some(b) = base {
        cmd.arg(b);
    }
    let out = cmd.output().expect("bin/semver --list process must spawn");
    assert!(out.status.success(), "bin/semver --list failed");
    parse_semver_list(&out.stdout)
}

fn assert_semver_shards_cover_unsharded(
    root: &Path,
    base: Option<&str>,
    expect_all_nonempty: bool,
) {
    let (all_crates, all_axa) = run_semver_list(root, None, base);
    let mut union_crates = BTreeSet::new();
    let mut union_axa = 0_usize;
    let mut shard_sizes = Vec::new();
    for shard in ["1/3", "2/3", "3/3"] {
        let (crates, axa) = run_semver_list(root, Some(shard), base);
        let size = crates
            .len()
            .checked_add(usize::from(axa))
            .expect("shard size fits in usize");
        shard_sizes.push(size);
        if expect_all_nonempty {
            assert!(size > 0, "shard {shard} unexpectedly empty");
        }
        for pkg in crates {
            assert!(
                union_crates.insert(pkg.clone()),
                "crate {pkg} duplicated across shards"
            );
        }
        if axa {
            union_axa = union_axa.checked_add(1).expect("shard count fits in usize");
        }
    }
    assert_eq!(union_crates, all_crates);
    assert_eq!(union_axa, usize::from(all_axa));

    let total_units = all_crates
        .len()
        .checked_add(usize::from(all_axa))
        .expect("total unit count fits in usize");
    if total_units <= 4 {
        assert_eq!(
            shard_sizes.get(1).copied(),
            Some(0),
            "small selection should stay on shard 1"
        );
        assert_eq!(
            shard_sizes.get(2).copied(),
            Some(0),
            "small selection should stay on shard 1"
        );
    }
}

#[test]
fn bin_semver_shards_partition_every_selection_without_overlap_or_loss() {
    let root = repo_root();
    assert_semver_shards_cover_unsharded(root, None, true);
    assert_semver_shards_cover_unsharded(
        root,
        Some("0000000000000000000000000000000000000000"),
        true,
    );
    assert_semver_shards_cover_unsharded(root, Some("HEAD"), false);

    let has_parent = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD~1"])
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .is_ok_and(|out| out.status.success());
    if has_parent {
        assert_semver_shards_cover_unsharded(root, Some("HEAD~1"), false);
    }
}

#[test]
fn container_policy_holds_and_catches_planted_faults() {
    let root = repo_root();
    let script = root.join("bin/check-containers");
    for args in [&["--selftest"][..], &[][..]] {
        let out = std::process::Command::new("python3")
            .arg(&script)
            .args(args)
            .current_dir(root)
            .output()
            .expect("python3 bin/check-containers");
        assert!(
            out.status.success(),
            "bin/check-containers {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// The crates `cargo tree` shows `axa` building with `feature` alone, besides its own
/// defaults, without dev-dependencies.
fn built_with(root: &Path, feature: &str) -> String {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["tree", "--locked", "-p", "axa", "-e", "normal,build"])
        .args(["--prefix", "none", "--features", feature])
        .current_dir(root)
        .output()
        .expect("cargo tree");
    assert!(
        out.status.success(),
        "cargo tree --features {feature}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn features_that_fetch_nothing_build_no_http_client() {
    let root = repo_root();
    let cargo_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    // Default features stay empty (P-1 / minimal compile-time critical path).
    assert!(cargo_toml.contains("\ndefault = []\n"), "default features");
    let http_client = |tree: &str| {
        tree.lines()
            .any(|line| line.starts_with("reqwest v") || line.starts_with("axa-http-client v"))
    };
    // What is looked for is found where it is meant to be.
    assert!(http_client(&built_with(root, "http-client")));
    for feature in ["paseto", "audit-log", "postgres-sqlx", "queue", "outbox"] {
        let tree = built_with(root, feature);
        assert!(!http_client(&tree), "feature `{feature}` builds:\n{tree}");
    }
}

/// That each of these crates hides its secrets is what its own tests show (CLI-21): this
/// shows only that none has lost its summary.
#[test]
fn every_secret_bearing_crate_exposes_redacted_settings() {
    let root = repo_root();
    // Every secret-bearing I/O & auth subcrate exposes `redacted_settings` for `cli::check_with_extra`.
    for rel in [
        "crates/axa-oidc-auth/src/lib.rs",
        "crates/axa-paseto-auth/src/key_fetch.rs",
        "crates/axa-audit-log/src/lib.rs",
        "crates/axa-mail/src/lib.rs",
        "crates/axa-opentelemetry/src/lib.rs",
        "crates/axa-redis-cache/src/lib.rs",
        "crates/axa-storage-with-apache-arrow-and-aws/src/lib.rs",
    ] {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(
            src.contains("pub fn redacted_settings"),
            "{rel} must expose `pub fn redacted_settings` (T-231/T-235)"
        );
    }
}

/// Every `#[ignore]` test of the root crate is run by a command CI runs, with the
/// features it needs. One that none selects shows only as `ignored`, and guards nothing.
#[cfg(unix)]
#[test]
fn every_ignored_root_test_is_run_by_ci() {
    let root = repo_root();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    let cargo_toml = read("Cargo.toml");
    let commands = ci_ignored_test_commands(root);

    // Each test target's files: the modules of `main`, and the targets of their own.
    let mut targets: Vec<(String, String, Vec<String>)> = Vec::new();
    for (attributes, line) in items(&read("tests/main.rs")) {
        if let Some(module) = line.strip_prefix("mod ").and_then(|m| m.strip_suffix(';')) {
            targets.push(("main".into(), module.into(), cfgs(&attributes)));
        }
    }
    for table in cargo_toml.split("[[test]]").skip(1) {
        let name = table
            .split_once("name = \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(name, _)| name.to_string())
            .expect("a [[test]] name");
        if name != "main" {
            targets.push((name.clone(), name, Vec::new()));
        }
    }

    let mut found = 0_usize;
    let mut unrun = Vec::new();
    for (target, file, module_cfgs) in &targets {
        let source = read(&format!("tests/{file}.rs"));
        let file_cfgs: Vec<String> = source
            .split("#![cfg(")
            .skip(1)
            .map(|rest| rest.split_once(")]").expect("a closed cfg").0.to_string())
            .collect();
        for (attributes, line) in items(&source) {
            if !attributes.iter().any(|a| a.starts_with("#[ignore")) {
                continue;
            }
            let test = line
                .split_once("fn ")
                .and_then(|(_, rest)| rest.split_once('('))
                .map(|(name, _)| name)
                .expect("an ignored test function");
            found += 1;
            let path = if target == "main" {
                format!("{file}::{test}")
            } else {
                test.to_string()
            };
            let mut needs = module_cfgs.clone();
            needs.extend(file_cfgs.iter().cloned());
            needs.extend(cfgs(&attributes));
            let run = commands.iter().any(|command| {
                (command.targets.is_empty() || command.targets.contains(target))
                    && (command.filters.is_empty()
                        || command.filters.iter().any(|f| path.contains(f.as_str())))
                    && needs.iter().all(|cfg| cfg_holds(cfg, &command.features))
            });
            if !run {
                unrun.push(format!("{target}: {path}"));
            }
        }
    }
    // A test in a file this did not read would pass unchecked.
    let mut files = Vec::new();
    collect_files(&root.join("tests"), "rs", &|_| false, &mut files);
    let written = files
        .iter()
        .flat_map(|file| {
            let source = std::fs::read_to_string(file).unwrap();
            source
                .lines()
                .filter(|line| line.starts_with("#[ignore"))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .count();
    assert_eq!(
        found, written,
        "an ignored test in a file of no known target"
    );
    assert!(
        unrun.is_empty(),
        "no command in bin/test-ignored that CI runs selects:\n{}",
        unrun.join("\n")
    );
}

/// What one `cargo test ... -- --ignored` of the root crate selects.
#[cfg(unix)]
struct TestCommand {
    features: BTreeSet<String>,
    targets: Vec<String>,
    filters: Vec<String>,
}

/// The root crate's commands in the suites of `bin/test-ignored` that CI runs.
#[cfg(unix)]
fn ci_ignored_test_commands(root: &Path) -> Vec<TestCommand> {
    let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    let suites: Vec<&str> = ci
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_once("bin/test-ignored "))
        .filter_map(|(_, rest)| rest.split_whitespace().next())
        .collect();
    let listed = std::process::Command::new("sh")
        .arg("bin/test-ignored")
        .arg("--list")
        .args(&suites)
        .current_dir(root)
        .output()
        .expect("bin/test-ignored --list");
    assert!(listed.status.success(), "{listed:?}");

    let table = feature_table(&std::fs::read_to_string(root.join("Cargo.toml")).unwrap());
    let mut commands = Vec::new();
    for line in String::from_utf8(listed.stdout).unwrap().lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(split) = words.iter().position(|word| *word == "--") else {
            continue;
        };
        let (cargo, harness) = words.split_at(split);
        if cargo.contains(&"-p") || !harness.contains(&"--ignored") {
            continue;
        }
        let after = |flag: &str| {
            cargo
                .windows(2)
                .filter(|pair| pair[0] == flag)
                .map(|pair| pair[1].to_string())
                .collect::<Vec<_>>()
        };
        let mut wanted: Vec<String> = after("--features")
            .iter()
            .flat_map(|list| list.split(',').map(str::to_string))
            .collect();
        if cargo.contains(&"--all-features") {
            wanted.extend(table.keys().cloned());
        }
        let mut features = BTreeSet::new();
        while let Some(feature) = wanted.pop() {
            if let Some(implied) = table.get(&feature)
                && features.insert(feature)
            {
                wanted.extend(implied.iter().cloned());
            }
        }
        commands.push(TestCommand {
            features,
            targets: after("--test"),
            filters: harness
                .iter()
                .filter(|word| !word.starts_with('-'))
                .map(ToString::to_string)
                .collect(),
        });
    }
    assert!(!commands.is_empty(), "no root test command in {suites:?}");
    commands
}

/// Each feature of `[features]`, with what it turns on.
#[cfg(unix)]
fn feature_table(cargo_toml: &str) -> BTreeMap<String, Vec<String>> {
    let section = cargo_toml
        .split_once("\n[features]\n")
        .expect("[features]")
        .1;
    let section = section.split("\n[").next().unwrap_or(section);
    let mut table = BTreeMap::new();
    let mut name = String::new();
    for line in section.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        if let Some((key, _)) = line.split_once(" = [") {
            name = key.to_string();
            table.insert(name.clone(), Vec::new());
        }
        let quoted = line.split('"').skip(1).step_by(2);
        table
            .get_mut(&name)
            .into_iter()
            .for_each(|list| list.extend(quoted.clone().map(str::to_string)));
    }
    table
}

/// Each line of code in `source`, with the outer attributes written over it.
#[cfg(unix)]
fn items(source: &str) -> Vec<(Vec<String>, &str)> {
    let mut found = Vec::new();
    let mut attributes: Vec<String> = Vec::new();
    let mut open: Option<String> = None;
    for line in source.lines() {
        let trimmed = line.trim();
        if open.is_none() && line.starts_with("#[") {
            open = Some(String::new());
        }
        if let Some(mut attribute) = open.take() {
            attribute.push_str(trimmed);
            if attribute.matches('[').count() == attribute.matches(']').count() {
                attributes.push(attribute);
            } else {
                open = Some(attribute);
            }
        } else if !trimmed.is_empty() && !trimmed.starts_with("//") {
            found.push((std::mem::take(&mut attributes), line));
        }
    }
    found
}

/// The predicates of the `#[cfg(..)]` attributes among `attributes`.
#[cfg(unix)]
fn cfgs(attributes: &[String]) -> Vec<String> {
    attributes
        .iter()
        .filter_map(|a| a.strip_prefix("#[cfg(")?.strip_suffix(")]"))
        .map(str::to_string)
        .collect()
}

/// Whether a `cfg` predicate holds on Unix with `features` on. `axa_db` is chosen as
/// `build.rs` chooses it.
#[cfg(unix)]
fn cfg_holds(predicate: &str, features: &BTreeSet<String>) -> bool {
    let predicate = predicate.trim();
    if predicate == "unix" {
        return true;
    }
    if let Some((operator, rest)) = predicate.split_once('(') {
        let rest = rest.strip_suffix(')').expect("a closed predicate");
        // The brackets open at each character, so that only the outer commas split.
        let mut open = Vec::new();
        let mut parts = rest
            .split(|c| {
                match c {
                    '(' => open.push(c),
                    ')' => drop(open.pop()),
                    _ => {}
                }
                c == ',' && open.is_empty()
            })
            .filter(|part| !part.trim().is_empty());
        return match operator.trim() {
            "all" => parts.all(|part| cfg_holds(part, features)),
            "any" => parts.any(|part| cfg_holds(part, features)),
            "not" => !parts.all(|part| cfg_holds(part, features)),
            other => panic!("unknown cfg operator {other}"),
        };
    }
    let (key, value) = predicate.split_once('=').expect("key = value");
    let value = value.trim().trim_matches('"');
    match key.trim() {
        "feature" => features.contains(value),
        "axa_db" => ["postgres", "mysql", "sqlite"]
            .iter()
            .flat_map(|db| ["sqlx", "seaorm", "diesel", "toasty"].map(|library| (db, library)))
            .find(|(db, library)| features.contains(&format!("{db}-{library}")))
            .is_some_and(|(db, library)| value == format!("{db}_{library}")),
        other => panic!("unknown cfg key {other}"),
    }
}
