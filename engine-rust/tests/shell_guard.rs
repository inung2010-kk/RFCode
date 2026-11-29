//! E4: the Rust shell guard gives every verdict the old guard gave (contracts/shell-guard/cases.jsonl).

use rf_engine::tools::guard::shell::shell_refusal;

#[derive(serde::Deserialize)]
struct Case {
    id: String,
    cmd: String,
    refusal: Option<String>,
}

#[test]
fn every_contract_verdict_is_identical() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts/shell-guard/cases.jsonl");
    let raw = std::fs::read_to_string(path).expect("contracts/shell-guard/cases.jsonl");
    let cases: Vec<Case> = raw.lines().map(|l| serde_json::from_str(l).expect("case line")).collect();
    assert_eq!(cases.len(), 1190, "manifest.json cases.total");
    let wrong: Vec<String> = cases
        .iter()
        .filter(|c| shell_refusal(&c.cmd) != c.refusal)
        .map(|c| format!("{} {:?}\n  want {:?}\n  got  {:?}", c.id, c.cmd, c.refusal, shell_refusal(&c.cmd)))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        cases.len(),
        wrong[..wrong.len().min(10)].join("\n")
    );
}

#[test]
fn length_counts_utf16_units() {
    let at_limit = "😀".repeat(5000);
    assert_eq!(shell_refusal(&at_limit).as_deref(), Some("part of it does not start with a plain command name (😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀😀); write the command out"));
    let over = format!("{at_limit}a");
    assert!(shell_refusal(&over).unwrap().starts_with("it is too long"));
}

#[test]
fn an_ampersand_prefix_wins_over_the_ampersand_operator() {
    // Found by a 200,000-command random comparison with the old guard: `&>|` and `&>&` have no target.
    let no_command = Some("part of it is a redirection with no command; write it with a command (for example `: > file`, or `cat > file`)");
    for cmd in ["&>| for ", "&>& then| echo x=1 for   ", "&>| case 1> *) &> [ls |"] {
        assert_eq!(shell_refusal(cmd).as_deref(), no_command, "{cmd:?}");
    }
    assert_eq!(shell_refusal("ls &>>log"), None);
}
