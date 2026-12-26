//! "mcp-forge" may not come back into text an operator's customers can see:
//! an install can carry the operator's own name.

use std::path::{Path, PathBuf};

/// Where it may still stand: file, exact text and reason. A new mention
/// fails, and so does an entry that no longer matches.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "server/src/security.rs",
        "`X-Mcp-Forge` header",
        "a header software reads",
    ),
    (
        "mcp/src/lib.rs",
        "DEFAULT_NAME: &str = \"mcp-forge\"",
        "the name without a brand",
    ),
    (
        "mcp/src/approvals.rs",
        "(mcp-forge serve)",
        "a command, for programs that start the server themselves",
    ),
    (
        "server/src/hosted/brand.rs",
        "DEFAULT_NAME: &str = \"mcp-forge\"",
        "the name without a brand",
    ),
    (
        "server/src/hosted/domains.rs",
        "\"_mcp-forge.{}\"",
        "the record of domains added before the neutral one",
    ),
    (
        "server/src/hosted/domains.rs",
        "\"mcp-forge-verify={}\"",
        "the record of domains added before the neutral one",
    ),
    (
        "server/src/hosted/startup.rs",
        "the database has no mcp-forge schema; run `mcp-forge migrate` first",
        "a command-line message",
    ),
    (
        "server/src/hosted/state_file.rs",
        "this mcp-forge reads version {VERSION}",
        "a command-line message",
    ),
    (
        "server/src/hosted/telemetry.rs",
        "with_service_name(\"mcp-forge\")",
        "traces",
    ),
    (
        "server/src/hosted/telemetry.rs",
        "tracer(\"mcp-forge\")",
        "traces",
    ),
    (
        "server/src/hosted/webhooks.rs",
        "\"mcp-forge-webhooks\"",
        "the User-Agent unless MCP_FORGE_USER_AGENT is set",
    ),
    (
        "server/src/log_files.rs",
        "\"mcp-forge-{}.log\"",
        "the data folder",
    ),
    (
        "server/src/log_files.rs",
        "strip_prefix(\"mcp-forge-\")",
        "the data folder",
    ),
    (
        "server/src/supervise.rs",
        "LISTENING: &str = \"mcp-forge: listening\"",
        "a line between the server and its parent, never shown",
    ),
    ("store/src/lib.rs", "\"mcp-forge.db\"", "the data folder"),
    (
        "store/src/operator.rs",
        "\"mcp-forge:home\"",
        "an internal reference",
    ),
    (
        "exec_http/src/lib.rs",
        "\"mcp-forge/\"",
        "the User-Agent unless MCP_FORGE_USER_AGENT is set",
    ),
    (
        "exec_http/src/secrets.rs",
        "KEYRING_SERVICE: &str = \"mcp-forge\"",
        "the keychain service",
    ),
    (
        "exec_sql/src/mssql.rs",
        "application_name(\"mcp-forge\")",
        "tells a database's owner who connects, like the User-Agent",
    ),
    (
        "exec_sql/src/pool.rs",
        "application_name(\"mcp-forge\")",
        "tells a database's owner who connects, like the User-Agent",
    ),
    (
        "exec_nosql/src/mongo.rs",
        "app_name = Some(\"mcp-forge\".into())",
        "tells a database's owner who connects, like the User-Agent",
    ),
    (
        "exec_nosql/src/redis_db.rs",
        "\"mcp-forge:probe\"",
        "an internal reference",
    ),
    (
        "hosted/src/keys.rs",
        "b\"mcp-forge data key v1\"",
        "the encryption label",
    ),
    (
        "importers/src/convert.rs",
        "\"x-mcp-forge-converted-from\"",
        "an internal reference",
    ),
];

/// Files of the server that only the self-hosted mode or the command line
/// uses, where the software keeps its name.
const SELF_HOSTED: &[&str] = &[
    "server/src/main.rs",
    "server/src/lib.rs",
    "server/src/config.rs",
    "server/src/login.rs",
    "server/src/login/",
    "server/src/upgrade/",
    "server/src/authz.rs",
    "server/src/users_api.rs",
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs" || x == "json") {
            out.push(p);
        }
    }
}

/// The file without comment lines and its inline tests.
fn code(text: &str) -> String {
    let end = text.find("\n#[cfg(test)]\nmod ").unwrap_or(text.len());
    text[..end]
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_old_name_is_nowhere_people_see_it() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut all = vec![];
    for c in std::fs::read_dir(crates).unwrap() {
        files(&c.unwrap().path().join("src"), &mut all);
    }
    assert!(all.len() > 100, "{}", all.len());
    let (mut left, mut used) = (vec![], vec![false; ALLOWED.len()]);
    for path in all {
        let file = path.strip_prefix(crates).unwrap().to_str().unwrap();
        let file = file.replace('\\', "/");
        if SELF_HOSTED.iter().any(|s| file.starts_with(s)) {
            continue;
        }
        let mut text = code(&std::fs::read_to_string(&path).unwrap());
        for (i, (f, allowed, _)) in ALLOWED.iter().enumerate() {
            if *f == file && text.contains(allowed) {
                used[i] = true;
                text = text.replace(allowed, "");
            }
        }
        left.extend(
            text.lines()
                .filter(|l| l.to_lowercase().contains("mcp-forge"))
                .map(|l| format!("{file}: {}", l.trim())),
        );
    }
    assert!(left.is_empty(), "\n{}", left.join("\n"));
    let unused: Vec<_> = (0..used.len())
        .filter(|i| !used[*i])
        .map(|i| ALLOWED[i])
        .collect();
    assert!(unused.is_empty(), "no longer there: {unused:#?}");
}
