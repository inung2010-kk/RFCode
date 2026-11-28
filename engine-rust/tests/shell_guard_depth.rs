//! GUARD #17 LOW-2: the deepest nesting that still fits under the length limit must not overflow a worker
//! thread's stack. tokio's worker threads default to 2 MiB; a plain thread with the same stack stands in for one.

use rf_engine::tools::guard::shell::shell_refusal;

const WORKER_STACK: usize = 2 * 1024 * 1024;
const MAX_COMMAND: usize = 10_000;

fn nested(open: &str, close: &str, core: &str) -> String {
    let depth = (MAX_COMMAND - core.len()) / (open.len() + close.len());
    format!("{}{core}{}", open.repeat(depth), close.repeat(depth))
}

#[test]
fn deepest_nesting_under_the_limit_runs_on_a_worker_sized_stack() {
    let inputs = [
        nested("$(", ")", "ls"),
        nested("<(", ")", "ls"),
        nested("echo `", "`", ""),
        nested("${", "}", "x"),
        nested("echo $(", ")", "ls"),
        nested("(", ")", "ls"),
        nested("{ ", "; }", "ls"),
        nested("$((", "))", "1"),
        nested("echo '$(", ")'", ""),
        nested("\"$(", ")\"", "ls"),
        "$(".repeat(MAX_COMMAND / 2),
        "'$(".repeat(MAX_COMMAND / 3),
    ];
    for cmd in inputs {
        assert!(cmd.len() <= MAX_COMMAND, "{} > limit", cmd.len());
        let head: String = cmd.chars().take(12).collect();
        let verdict = std::thread::Builder::new()
            .stack_size(WORKER_STACK)
            .spawn(move || shell_refusal(&cmd))
            .expect("spawn")
            .join();
        assert!(verdict.is_ok(), "panicked or overflowed on {head:?}…");
    }
}
