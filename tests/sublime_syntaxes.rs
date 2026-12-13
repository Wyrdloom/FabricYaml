//! Real Sublime Text syntax definitions read as Fabric Highlighter reads them.

/// This crate's folder, as Cargo names it when the tests run (not where they were built: a checkout that moved is
/// read where it is now).
fn fixtures_folder() -> String {
    std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| String::from(env!("CARGO_MANIFEST_DIR")))
}

#[test]
fn sublime_syntax_files_are_read_to_their_keys() {
    for (file, name, scope, extension) in [
        ("PowerShell.sublime-syntax", "PowerShell", "source.powershell", "ps1"),
        ("ProxyTerminal.sublime-syntax", "Proxy Terminal", "source.proxsh", "proxsh"),
    ] {
        let text = std::fs::read_to_string(format!("{}/tests/fixtures/{file}", fixtures_folder())).unwrap();
        let doc = fabric_yaml::load(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(doc["name"].as_str(), Some(name), "{file}");
        assert_eq!(doc["scope"].as_str(), Some(scope), "{file}");
        assert_eq!(doc["file_extensions"][0].as_str(), Some(extension), "{file}");
        let main = doc["contexts"]["main"].as_seq().unwrap_or_else(|| panic!("{file}: no main context"));
        assert!(!main.is_empty(), "{file}");
        // (Every rule is an include, or a match with a regex read whole, backslashes and all)
        for rule in main {
            assert!(rule.get("include").is_some() || rule["match"].as_str().is_some_and(|m| !m.is_empty()), "{file}: {rule:?}");
        }
    }
    let text = std::fs::read_to_string(format!("{}/tests/fixtures/PowerShell.sublime-syntax", fixtures_folder())).unwrap();
    let doc = fabric_yaml::load(&text).unwrap();
    assert_eq!(doc["first_line_match"].as_str(), Some(r"^#!.*\bpwsh\b"));
    assert_eq!(doc["variables"]["name"].as_str(), Some("[A-Za-z_][A-Za-z0-9_]*"));
}
