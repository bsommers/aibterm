//! QA: the hand-written `swarm.toml` parser.

use aibterm_core::*;
use std::sync::mpsc;
use std::time::Duration;

fn parse(s: &str) -> AibResult<SwarmSpec> {
    SwarmSpec::from_toml_str(s)
}

fn agent(line: &str) -> AibResult<SwarmAgentSpec> {
    parse(&format!("[[agents]]\nid = \"a\"\n{line}")).map(|mut s| s.agents.remove(0))
}

#[test]
fn accepts_the_documented_subset() {
    for doc in ["", "\n\n# only a comment\r\n", "[swarm]", "name=\"n\""] {
        let s = parse(doc).unwrap_or_else(|e| panic!("{doc:?}: {e}"));
        assert!(s.agents.is_empty());
    }
    let s = parse("[[agents]] # c\r\nid='a#b' # c\r\n[swarm]\r\nstagger_ms=1_000\r\n").unwrap();
    assert_eq!((s.agents[0].id.as_str(), s.stagger_ms), ("a#b", 1000));

    let strings = [
        (r#"role = "a\"b # c" # d"#, "a\"b # c"),
        (r#"role = "t\tn\nr\r\\""#, "t\tn\nr\r\\"),
        (r#"role = 'C:\x\"'"#, r#"C:\x\""#),
        (r#"role = """#, ""),
        (r#"role = "k = v ] [""#, "k = v ] ["),
    ];
    for (line, want) in strings {
        let got = agent(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        assert_eq!(got.role.as_deref(), Some(want), "{line}");
    }
    let arrays: [(&str, &[&str]); 5] = [
        ("args = []", &[]),
        ("args = [  ]", &[]),
        (r#"args = ["a,b", 'c]d', ]"#, &["a,b", "c]d"]),
        (r#"args = ["\"", ""]"#, &["\"", ""]),
        (r#"args = ["é字"] # x"#, &["é字"]),
    ];
    for (line, want) in arrays {
        assert_eq!(agent(line).unwrap().args, want, "{line}");
    }
    assert_eq!(
        agent(r#"env = ["K=a=b", "E="]"#).unwrap().env,
        vec![("K".into(), "a=b".into()), ("E".into(), String::new())]
    );
    assert_eq!(
        agent("cols = 65535\nrows = 0").map(|a| (a.cols, a.rows)),
        Ok((Some(u16::MAX), Some(0)))
    );
}

#[test]
fn rejects_malformed_documents_with_a_line_number() {
    let bad = [
        "[swarm",
        "[[agents]",
        "[agents]",
        "[ swarm ]",
        "key",
        "= 1",
        "bogus = 1",
        "name = \"",
        "name = '",
        "name = \"a",
        "name = a",
        "name = 1",
        "name = \"a\\q\"",
        "name = \"a\\\"",
        "stagger_ms = -1",
        "stagger_ms = 1.5",
        "stagger_ms = 0x10",
        "stagger_ms = 18446744073709551616",
        "stagger_ms = \"5\"",
        "layout = \"tabs\"",
        "[[agents]]",
        "[[agents]]\nid = \"  \"",
        "[[agents]]\nid = \"a\"\ncols = 65536",
        "[[agents]]\nid = \"a\"\ncount = 0",
        "[[agents]]\nid = \"a\"\nargs = [\"x\"",
        "[[agents]]\nid = \"a\"\nargs = [x]",
        "[[agents]]\nid = \"a\"\nargs = [\n\"x\"\n]",
        "[[agents]]\nid = \"a\"\nenv = \"K=V\"",
        "[[agents]]\nid = \"a\"\nrestart_policy = \"sometimes\"",
        "[[agents]]\nid = \"a\"\nname = \"x\"",
    ];
    for doc in bad {
        let err = match parse(doc) {
            Err(e) => e.to_string(),
            Ok(s) => panic!("accepted {doc:?}: {s:?}"),
        };
        assert!(err.contains("line "), "{doc:?}: {err}");
    }
}

#[test]
fn counts_are_capped_even_when_enormous() {
    for count in [65u64, u32::MAX as u64, u64::MAX] {
        let s = parse(&format!("[[agents]]\nid=\"a\"\ncount={count}")).unwrap();
        assert!(s.expand_agents().is_err(), "{count}");
    }
    let s = parse("[[agents]]\nid=\"a\"\ncount=63\n[[agents]]\nid=\"b\"").unwrap();
    assert_eq!(s.expand_agents().unwrap().len(), MAX_SWARM_AGENTS);
    let s = parse(&"[[agents]]\nid=\"a\"\n".repeat(65)).unwrap();
    assert!(s.expand_agents().is_err());
    let long = format!("name = \"{}\"", "x".repeat(2_000_000));
    assert_eq!(parse(&long).unwrap().name.len(), 2_000_000);
}

#[test]
fn seeded_mutation_fuzz_neither_panics_nor_hangs() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let base = "[swarm]\nname = \"s\" # c\nstagger_ms = 5\nlayout = 'grid'\n\
                    [[agents]]\nid = \"a\"\nargs = [\"x\\\"y\", 'z']\nenv = [\"K=V\"]\n\
                    cols = 80\ncount = 3\nrestart_policy = \"always\"\n";
        let alphabet: Vec<char> = "\"'\\#=[],\n\r\t _09az-é字\u{0}\u{2028}".chars().collect();
        for seed in 1..=60_000u64 {
            let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut next = move |n: usize| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x % n as u64) as usize
            };
            let mut doc: Vec<char> = base.chars().collect();
            for _ in 0..1 + next(12) {
                if doc.is_empty() {
                    break;
                }
                let at = next(doc.len());
                match next(4) {
                    0 => doc[at] = alphabet[next(alphabet.len())],
                    1 => doc.insert(at, alphabet[next(alphabet.len())]),
                    2 => {
                        doc.remove(at);
                    }
                    _ => doc.truncate(at + 1),
                }
            }
            let doc: String = doc.into_iter().collect();
            let ok = std::panic::catch_unwind(|| {
                if let Ok(spec) = SwarmSpec::from_toml_str(&doc) {
                    let _ = spec.expand_agents();
                }
            })
            .is_ok();
            if !ok {
                tx.send(Some((seed, doc))).unwrap();
                return;
            }
        }
        tx.send(None).unwrap();
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(None) => {}
        Ok(Some((seed, doc))) => panic!("parser panicked, seed {seed}: {doc:?}"),
        Err(e) => panic!("parser hung or died: {e}"),
    }
}

#[test]
fn strings_with_stray_quotes_are_rejected() {
    for doc in [
        r#"name = "a" "b""#,
        r#"name = 'a' 'b'"#,
        r#"name = """"#,
        "[[agents]]\nid = \"a\"\nargs = [\"-c\" \"ls\"]",
    ] {
        let got = parse(doc);
        assert!(got.is_err(), "accepted {doc:?}: {got:?}");
    }
}

#[test]
fn duplicate_keys_are_rejected() {
    for doc in [
        "name = \"a\"\nname = \"b\"",
        "[[agents]]\nid = \"a\"\nid = \"b\"",
    ] {
        assert!(parse(doc).is_err(), "accepted {doc:?}");
    }
}

#[test]
fn expanded_agent_ids_are_unique() {
    for doc in [
        "[[agents]]\nid=\"w\"\n[[agents]]\nid=\"w\"",
        "[[agents]]\nid=\"w\"\ncount=2\n[[agents]]\nid=\"w-1\"",
    ] {
        if let Ok(agents) = parse(doc).unwrap().expand_agents() {
            let mut ids: Vec<_> = agents.iter().map(|a| a.id.clone()).collect();
            ids.sort();
            let n = ids.len();
            ids.dedup();
            assert_eq!(ids.len(), n, "duplicate ids from {doc:?}");
        }
    }
}

#[test]
fn empty_agent_list_is_an_error() {
    for doc in ["", "[swarm]\nname = \"x\""] {
        assert!(parse(doc).unwrap().expand_agents().is_err(), "{doc:?}");
    }
}

/// The wire form stays open to fields that a newer client may send.
#[test]
fn a_json_spec_ignores_fields_it_does_not_know() {
    let json = r#"{"agents":[{"id":"a","added_later":1}],"added_later":true}"#;
    let spec: SwarmSpec = serde_json::from_str(json).unwrap();
    assert_eq!(spec.agents[0].id, "a");
}

/// A parse error names the line and never repeats a value: an `env` entry may be a token.
#[test]
fn parse_errors_do_not_repeat_values() {
    for line in [
        r#"env = ["TOKEN=very-secret" "x"]"#,
        r#"env = ["very-secret"]"#,
        r#"env = [very-secret]"#,
        r#"env = "TOKEN=very-secret""#,
        r#"args = ["very-secret\q"]"#,
        r#"cols = very-secret"#,
        r#"[[agents]] env = ["TOKEN=very-secret"]"#,
    ] {
        let err = agent(line).unwrap_err().to_string();
        assert!(!err.contains("very-secret"), "{line}: {err}");
        assert!(err.contains("line"), "{line}: {err}");
    }
}

#[test]
fn json_spec_accepts_the_documented_harness_names() {
    for name in ["opencode", "cursor-agent"] {
        let json = format!(r#"{{"agents":[{{"id":"a","harness":"{name}"}}]}}"#);
        let spec: SwarmSpec = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(spec.agents[0].harness, HarnessKind::parse(name));
    }
}

#[test]
fn a_bare_unknown_harness_is_refused_but_a_program_path_is_kept() {
    let err = agent(r#"harness = "cluade""#).unwrap_err().to_string();
    assert!(err.contains("line 3") && err.contains("cluade"), "{err}");
    assert_eq!(
        agent(r#"harness = "/Opt/Tool""#).unwrap().harness,
        HarnessKind::Custom("/Opt/Tool".into())
    );
}

#[test]
fn empty_array_elements_and_a_zero_count_are_rejected() {
    for line in [r#"args = [,]"#, r#"args = ["a",,"b"]"#, r#"args = [,"a"]"#] {
        assert!(agent(line).is_err(), "accepted {line}");
    }
    let spec: SwarmSpec = serde_json::from_str(r#"{"agents":[{"id":"a","count":0}]}"#).unwrap();
    assert!(spec.expand_agents().is_err());
}
