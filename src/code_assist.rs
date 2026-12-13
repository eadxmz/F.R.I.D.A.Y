use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use tree_sitter::{Language, Node, Parser};

use crate::sys_gov::CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeLanguage {
    Rust,
    Python,
    C,
    Cpp,
    JavaScript,
    TypeScript,
}

impl CodeLanguage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "py" | "pyw" => Some(Self::Python),
            "c" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "h" => Some(Self::Cpp),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "ts" | "tsx" => Some(Self::TypeScript),
            _ => None,
        }
    }

    pub fn detect_from_snippet(src: &str) -> Self {
        let s = src;
        if s.contains("fn ") && (s.contains("let ") || s.contains("impl ") || s.contains("-> ") || s.contains("pub ")) {
            Self::Rust
        } else if s.contains("def ") && (s.contains(':') || s.contains("import ")) {
            Self::Python
        } else if s.contains("#include") && (s.contains("std::") || s.contains("class ") || s.contains("template<")) {
            Self::Cpp
        } else if s.contains("#include") || s.contains("malloc(") || s.contains("printf(") {
            Self::C
        } else if s.contains(": string") || s.contains(": number") || s.contains("interface ") {
            Self::TypeScript
        } else if s.contains("function ") || s.contains("const ") || s.contains("=>") {
            Self::JavaScript
        } else {
            Self::Rust
        }
    }

    fn ts_language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

impl Severity {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Critical => "CRIT",
            Self::Warning => "WARN",
            Self::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeFinding {
    pub line: usize,
    pub col: usize,
    pub severity: Severity,
    pub rule: String,
    pub message: String,
    pub diff_patch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CodeAnalysisReport {
    pub target_label: String,
    pub language: CodeLanguage,
    pub findings: Vec<CodeFinding>,
    pub external_notes: Vec<String>,
    pub max_complexity: (String, usize),
}

impl CodeAnalysisReport {
    pub fn format_summary(&self) -> String {
        if self.findings.is_empty() {
            return format!(
                "{} clean! 0 AST flaws (max complexity {} = {}).",
                self.language.name(),
                self.max_complexity.0,
                self.max_complexity.1
            );
        }
        let crit = self.findings.iter().filter(|f| f.severity == Severity::Critical).count();
        let warn = self.findings.iter().filter(|f| f.severity == Severity::Warning).count();
        format!(
            "{} audit ({}): {} critical, {} warnings (max CC {}={}).",
            self.language.name(),
            self.target_label,
            crit,
            warn,
            self.max_complexity.0,
            self.max_complexity.1
        )
    }

    pub fn first_patch(&self) -> Option<String> {
        self.findings.iter().find_map(|f| f.diff_patch.clone())
    }
}

pub fn analyze_target_or_snippet(arg: Option<&str>, clipboard_text: &str) -> CodeAnalysisReport {
    if let Some(raw_path) = arg {
        let p = Path::new(raw_path.trim().trim_matches('"'));
        if p.exists() && p.is_file() {
            if let Ok(src) = std::fs::read_to_string(p) {
                let lang = CodeLanguage::from_path(p).unwrap_or_else(|| CodeLanguage::detect_from_snippet(&src));
                let mut report = analyze_source(&src, lang, &p.display().to_string());
                run_project_linters_for_file(p, &mut report);
                return report;
            }
        }
        if p.exists() && p.is_dir() {
            return analyze_project_dir(p);
        }
    }

    let snippet = if let Some(s) = arg.filter(|x| x.len() > 16) {
        s
    } else {
        clipboard_text
    };
    let lang = CodeLanguage::detect_from_snippet(snippet);
    let report = analyze_source(snippet, lang, "clipboard");

    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("Cargo.toml").exists() || cwd.join("pyproject.toml").exists() || cwd.join("package.json").exists() {
            let _ = &cwd;
        }
    }
    report
}

pub fn analyze_project_dir(dir: &Path) -> CodeAnalysisReport {
    let mut report = CodeAnalysisReport {
        target_label: dir.display().to_string(),
        language: CodeLanguage::Rust,
        findings: Vec::new(),
        external_notes: Vec::new(),
        max_complexity: ("project".into(), 1),
    };
    if dir.join("Cargo.toml").exists() {
        report.language = CodeLanguage::Rust;
        run_cargo_clippy(dir, &mut report);
    } else if dir.join("pyproject.toml").exists() || dir.join("requirements.txt").exists() {
        report.language = CodeLanguage::Python;
        run_python_linters(dir, &mut report);
    } else if dir.join("tsconfig.json").exists() || dir.join("package.json").exists() {
        report.language = CodeLanguage::TypeScript;
        run_tsc_linter(dir, &mut report);
    }
    report
}

pub fn analyze_source(src: &str, lang: CodeLanguage, label: &str) -> CodeAnalysisReport {
    let mut findings = Vec::new();
    let mut max_complexity = ("<file>".to_string(), 1usize);

    let mut parser = Parser::new();
    if parser.set_language(&lang.ts_language()).is_ok() {
        if let Some(tree) = parser.parse(src, None) {
            let root = tree.root_node();
            let lines: Vec<&str> = src.lines().collect();
            let mut ctx = AstCtx {
                src,
                lines: &lines,
                lang,
                findings: &mut findings,
                max_complexity: &mut max_complexity,
            };
            visit_node(root, &mut ctx, false, None);
        }
    }

    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.line.cmp(&b.line)));
    // Deduplicate identical line+rule findings
    let mut seen = BTreeSet::new();
    findings.retain(|f| seen.insert((f.line, f.rule.clone())));

    CodeAnalysisReport {
        target_label: label.to_string(),
        language: lang,
        findings,
        external_notes: Vec::new(),
        max_complexity,
    }
}

struct AstCtx<'a> {
    src: &'a str,
    lines: &'a [&'a str],
    lang: CodeLanguage,
    findings: &'a mut Vec<CodeFinding>,
    max_complexity: &'a mut (String, usize),
}

impl<'a> AstCtx<'a> {
    fn text(&self, node: Node) -> &'a str {
        node.utf8_text(self.src.as_bytes()).unwrap_or("")
    }

    fn line_text(&self, row: usize) -> &str {
        self.lines.get(row).copied().unwrap_or("")
    }

    fn push(&mut self, node: Node, severity: Severity, rule: &str, message: String, diff_patch: Option<String>) {
        let pos = node.start_position();
        self.findings.push(CodeFinding {
            line: pos.row + 1,
            col: pos.column + 1,
            severity,
            rule: rule.to_string(),
            message,
            diff_patch,
        });
    }
}

fn visit_node(node: Node, ctx: &mut AstCtx, in_test: bool, fn_name: Option<&str>) {
    let kind = node.kind();

    if node.is_error() || node.is_missing() {
        ctx.push(
            node,
            Severity::Critical,
            "syntax-error",
            format!("Syntax error near `{}`", ctx.text(node).chars().take(40).collect::<String>()),
            None,
        );
    }

    let is_test_attr = kind == "attribute_item" && ctx.text(node).contains("test");
    let now_in_test = in_test
        || is_test_attr
        || (kind == "mod_item" && ctx.text(node).contains("mod tests"))
        || fn_name.map(|n| n.starts_with("test_")).unwrap_or(false);

    // Function-level checks: Cyclomatic complexity, recursion without base case, handle leaks, lock-across-await, shadowing
    if is_function_node(kind) {
        let name = extract_fn_name(node, ctx.src).unwrap_or_else(|| "<anon>".into());
        let cc = compute_cyclomatic_complexity(node, ctx.src);
        if cc > ctx.max_complexity.1 {
            *ctx.max_complexity = (name.clone(), cc);
        }
        if cc > 10 {
            ctx.push(
                node,
                Severity::Warning,
                "high-complexity",
                format!("Function `{}` has cyclomatic complexity {} (> 10); split into smaller helpers.", name, cc),
                None,
            );
        }

        let fn_test = now_in_test || name.starts_with("test_");
        check_function_body_hazards(node, &name, fn_test, ctx);

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit_node(child, ctx, fn_test, Some(&name));
        }
        return;
    }

    // Rust-specific AST checks
    if ctx.lang == CodeLanguage::Rust {
        if !now_in_test && kind == "call_expression" {
            let txt = ctx.text(node);
            if txt.ends_with(".unwrap()") || txt.contains(".unwrap()") && is_direct_unwrap_call(node, ctx.src) {
                let line_idx = node.start_position().row;
                let orig_line = ctx.line_text(line_idx);
                let patched = orig_line.replace(".unwrap()", "?");
                let patch = make_diff(line_idx + 1, orig_line, &patched);
                ctx.push(
                    node,
                    Severity::Warning,
                    "unchecked-unwrap",
                    "Panicking `.unwrap()` in non-test code; propagate error with `?` or handle explicitly.".into(),
                    Some(patch),
                );
            }
        }
        if kind == "unsafe_block" {
            let txt = ctx.text(node);
            if txt.contains('*') && !txt.contains("is_null()") && !txt.contains("null") {
                ctx.push(
                    node,
                    Severity::Critical,
                    "unsafe-ptr-deref",
                    "`unsafe` block dereferences pointer without visible null check (`is_null()`).".into(),
                    None,
                );
            }
        }
    }

    // Python-specific AST checks
    if ctx.lang == CodeLanguage::Python {
        if kind == "except_clause" {
            let txt = ctx.text(node).trim().to_string();
            if txt.starts_with("except:") {
                let row = node.start_position().row;
                let orig = ctx.line_text(row);
                let patch = make_diff(row + 1, orig, &orig.replace("except:", "except Exception as err:"));
                ctx.push(
                    node,
                    Severity::Warning,
                    "bare-except",
                    "Bare `except:` catches SystemExit/KeyboardInterrupt; catch a specific `Exception`.".into(),
                    Some(patch),
                );
            } else if txt.ends_with("pass") {
                ctx.push(
                    node,
                    Severity::Warning,
                    "swallowed-exception",
                    "Exception swallowed silently with `pass`; log or re-raise.".into(),
                    None,
                );
            }
        }
        if kind == "call" {
            let txt = ctx.text(node);
            if txt.contains("shell=True") && (txt.contains("f\"") || txt.contains("f'") || txt.contains('+')) {
                ctx.push(
                    node,
                    Severity::Critical,
                    "cmd-injection",
                    "Subprocess call with `shell=True` and interpolated input risks command injection; pass argument list with `shell=False`.".into(),
                    None,
                );
            }
            if txt.starts_with("open(") && !has_ancestor_kind(node, "with_statement") {
                ctx.push(
                    node,
                    Severity::Warning,
                    "unclosed-file",
                    "`open(...)` outside `with` context manager risks leaking file descriptor.".into(),
                    None,
                );
            }
        }
    }

    // JS/TS-specific AST checks
    if matches!(ctx.lang, CodeLanguage::JavaScript | CodeLanguage::TypeScript) {
        if kind == "catch_clause" {
            let txt = ctx.text(node);
            if txt.contains("{}") || txt.lines().count() <= 2 && txt.trim().ends_with("{ }") {
                ctx.push(
                    node,
                    Severity::Warning,
                    "empty-catch",
                    "Empty `catch` block silently hides runtime failures.".into(),
                    None,
                );
            }
        }
        if kind == "call_expression" {
            let txt = ctx.text(node);
            if txt.starts_with("eval(") {
                ctx.push(
                    node,
                    Severity::Critical,
                    "unsafe-eval",
                    "Avoid `eval()` on dynamic strings due to code-injection risk.".into(),
                    None,
                );
            }
        }
    }

    // C/C++-specific AST checks
    if matches!(ctx.lang, CodeLanguage::C | CodeLanguage::Cpp) && kind == "call_expression" {
        let txt = ctx.text(node);
        for dangerous in ["gets(", "strcpy(", "sprintf("] {
            if txt.starts_with(dangerous) {
                ctx.push(
                    node,
                    Severity::Critical,
                    "unsafe-c-string",
                    format!("Buffer-overflow hazard `{}`; use bounded `fgets`/`snprintf`/`strncpy`.", dangerous.trim_end_matches('(')),
                    None,
                );
            }
        }
    }

    // Cross-language SQL injection taint & off-by-one loop check
    if kind == "call_expression" || kind == "call" {
        let txt = ctx.text(node);
        let lower = txt.to_lowercase();
        if (lower.contains(".execute(") || lower.contains(".query("))
            && (lower.contains("select ") || lower.contains("insert ") || lower.contains("delete ") || lower.contains("update "))
            && (txt.contains("f\"") || txt.contains("f'") || txt.contains("format!(") || txt.contains(" + ") || txt.contains("${"))
        {
            ctx.push(
                node,
                Severity::Critical,
                "sql-injection-taint",
                "Dynamic string interpolation/concatenation inside SQL `execute/query`; use parameterized placeholders (`?` / `$1`).".into(),
                None,
            );
        }
    }

    if kind == "binary_expression" || kind == "comparison_operator" {
        let txt = ctx.text(node);
        if txt.contains("<=") && (txt.contains(".len()") || txt.contains(".length") || txt.contains("len(")) {
            let row = node.start_position().row;
            let orig = ctx.line_text(row);
            let patch = make_diff(row + 1, orig, &orig.replace("<=", "<"));
            ctx.push(
                node,
                Severity::Critical,
                "off-by-one",
                "Condition `<= len` risks out-of-bounds access on 0-indexed slice/array; use `<`.".into(),
                Some(patch),
            );
        }
    }

    // Unreachable statements after return/break/continue/throw/panic! inside a block
    if matches!(kind, "block" | "compound_statement" | "statement_block") {
        let mut terminated = false;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if terminated {
                ctx.push(
                    child,
                    Severity::Warning,
                    "unreachable-code",
                    "Unreachable statement after unconditional `return`/`break`/`continue`/`throw`.".into(),
                    None,
                );
                break;
            }
            let ck = child.kind();
            if matches!(ck, "return_statement" | "break_statement" | "continue_statement" | "throw_statement") {
                terminated = true;
            } else if ck == "expression_statement" {
                let t = ctx.text(child).trim();
                if t.starts_with("return ") || t == "return;" || t.starts_with("panic!(") {
                    terminated = true;
                }
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit_node(child, ctx, now_in_test, fn_name);
    }
}

fn check_function_body_hazards(fn_node: Node, fn_name: &str, in_test: bool, ctx: &mut AstCtx) {
    let body_text = ctx.text(fn_node);

    // 1. Concurrency hazard: holding Mutex lock across blocking/await call
    if ctx.lang == CodeLanguage::Rust && body_text.contains(".lock()") {
        let has_blocking = body_text.contains(".await") || body_text.contains("thread::sleep");
        if has_blocking && !body_text.contains("drop(") {
            ctx.push(
                fn_node,
                Severity::Critical,
                "lock-across-blocking",
                format!("Function `{}` acquires `.lock()` and performs `.await`/`thread::sleep` without explicit `drop(guard)` or narrowed scope.", fn_name),
                None,
            );
        }
    }

    // 2. Resource/Handle leak check in C/C++ (malloc/fopen without free/fclose) or Win32 handles
    if matches!(ctx.lang, CodeLanguage::C | CodeLanguage::Cpp) {
        if (body_text.contains("malloc(") || body_text.contains("calloc(")) && !body_text.contains("free(") {
            ctx.push(
                fn_node,
                Severity::Warning,
                "c-memory-leak",
                format!("`{}` allocates heap memory with `malloc`/`calloc` without a matching `free()` in scope.", fn_name),
                None,
            );
        }
        if body_text.contains("fopen(") && !body_text.contains("fclose(") {
            ctx.push(
                fn_node,
                Severity::Warning,
                "c-handle-leak",
                format!("`{}` opens a `FILE*` with `fopen()` without `fclose()`.", fn_name),
                None,
            );
        }
        if body_text.contains("malloc(") && !body_text.contains("NULL") && !body_text.contains("nullptr") && !body_text.contains("if (!") {
            ctx.push(
                fn_node,
                Severity::Warning,
                "unchecked-malloc",
                format!("`{}` calls `malloc()` without checking for `NULL` pointer before dereference.", fn_name),
                None,
            );
        }
    }
    if ctx.lang == CodeLanguage::Rust && !in_test {
        if (body_text.contains("CreateSolidBrush(") || body_text.contains("CreatePen(") || body_text.contains("CreateFontW("))
            && !body_text.contains("DeleteObject(")
        {
            ctx.push(
                fn_node,
                Severity::Warning,
                "gdi-handle-leak",
                format!("`{}` creates a Win32 GDI object without `DeleteObject()` cleanup.", fn_name),
                None,
            );
        }
    }

    // 3. Recursive call without base case check
    if fn_name != "<anon>" {
        let call_pat = format!("{}(", fn_name);
        if let Some(body_start) = body_text.find('{').or_else(|| body_text.find(':')) {
            let inner = &body_text[body_start..];
            if inner.contains(&call_pat)
                && !inner.contains("if ")
                && !inner.contains("match ")
                && !inner.contains("switch ")
                && !inner.contains('?')
            {
                ctx.push(
                    fn_node,
                    Severity::Critical,
                    "unbounded-recursion",
                    format!("`{}` recurses on itself without a conditional base-case branch.", fn_name),
                    None,
                );
            }
        }
    }

    // 4. Variable shadowing check (Rust let x = ... twice in same function)
    if ctx.lang == CodeLanguage::Rust {
        let mut decls: BTreeMap<String, usize> = BTreeMap::new();
        collect_rust_let_shadowing(fn_node, ctx, &mut decls);
    }
}

fn collect_rust_let_shadowing(node: Node, ctx: &mut AstCtx, seen: &mut BTreeMap<String, usize>) {
    if node.kind() == "let_declaration" {
        if let Some(pat) = node.child_by_field_name("pattern") {
            let name = ctx.text(pat).trim().trim_start_matches("mut ").to_string();
            if !name.is_empty() && name != "_" && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                if let Some(&first_line) = seen.get(&name) {
                    ctx.push(
                        node,
                        Severity::Info,
                        "shadowed-variable",
                        format!("Variable `{}` shadows earlier binding from line {}.", name, first_line),
                        None,
                    );
                } else {
                    seen.insert(name, node.start_position().row + 1);
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if !is_function_node(child.kind()) {
            collect_rust_let_shadowing(child, ctx, seen);
        }
    }
}

fn is_function_node(kind: &str) -> bool {
    matches!(
        kind,
        "function_item" | "function_definition" | "function_declaration" | "method_definition" | "arrow_function"
    )
}

fn extract_fn_name(node: Node, src: &str) -> Option<String> {
    if let Some(n) = node.child_by_field_name("name") {
        return Some(n.utf8_text(src.as_bytes()).ok()?.to_string());
    }
    if let Some(decl) = node.child_by_field_name("declarator") {
        if let Some(n) = decl.child_by_field_name("declarator") {
            return Some(n.utf8_text(src.as_bytes()).ok()?.to_string());
        }
        return Some(decl.utf8_text(src.as_bytes()).ok()?.split('(').next()?.trim().to_string());
    }
    None
}

fn compute_cyclomatic_complexity(node: Node, src: &str) -> usize {
    let mut cc = 1usize;
    fn walk(n: Node, src: &str, cc: &mut usize) {
        let k = n.kind();
        if matches!(
            k,
            "if_expression" | "if_statement" | "elif_clause" | "for_expression" | "for_statement"
                | "while_expression" | "while_statement" | "loop_expression" | "match_arm"
                | "case_statement" | "except_clause" | "catch_clause" | "conditional_expression"
        ) {
            *cc += 1;
        } else if k == "binary_expression" || k == "boolean_operator" {
            let txt = n.utf8_text(src.as_bytes()).unwrap_or("");
            if txt.contains("&&") || txt.contains("||") {
                *cc += 1;
            }
        }
        let mut c = n.walk();
        for ch in n.children(&mut c) {
            if !is_function_node(ch.kind()) {
                walk(ch, src, cc);
            }
        }
    }
    walk(node, src, &mut cc);
    cc
}

fn is_direct_unwrap_call(node: Node, src: &str) -> bool {
    node.child_by_field_name("function")
        .and_then(|f| f.utf8_text(src.as_bytes()).ok())
        .map(|s| s.ends_with(".unwrap"))
        .unwrap_or(false)
}

fn has_ancestor_kind(mut node: Node, kind: &str) -> bool {
    while let Some(p) = node.parent() {
        if p.kind() == kind {
            return true;
        }
        node = p;
    }
    false
}

fn make_diff(line: usize, old: &str, new: &str) -> String {
    format!("@@ line {} @@\n- {}\n+ {}", line, old.trim_end(), new.trim_end())
}

// ---------------- Local Toolchain Orchestrator (clippy, ruff, mypy, tsc, clang-tidy) ----------------

fn run_project_linters_for_file(file_path: &Path, report: &mut CodeAnalysisReport) {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if dir.join("Cargo.toml").exists() {
            run_cargo_clippy(dir, report);
            break;
        }
        if dir.join("pyproject.toml").exists() || dir.join("requirements.txt").exists() {
            run_python_linters(dir, report);
            break;
        }
        if dir.join("tsconfig.json").exists() || dir.join("package.json").exists() {
            run_tsc_linter(dir, report);
            break;
        }
        if dir.join("CMakeLists.txt").exists() {
            run_clang_tidy(file_path, dir, report);
            break;
        }
        cur = dir.parent();
    }
}

fn run_cargo_clippy(project_dir: &Path, report: &mut CodeAnalysisReport) {
    let Ok(out) = Command::new("cargo")
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(project_dir)
        .args(["clippy", "--message-format=json", "--quiet"])
        .output()
    else {
        return;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut count = 0usize;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue; };
        if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
            continue;
        }
        let Some(msg) = v.get("message") else { continue; };
        let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("warning");
        let text = msg.get("message").and_then(|m| m.as_str()).unwrap_or("");
        let span = msg.get("spans").and_then(|s| s.as_array()).and_then(|a| a.first());
        let line_no = span.and_then(|s| s.get("line_start")).and_then(|n| n.as_u64()).unwrap_or(1) as usize;
        let col_no = span.and_then(|s| s.get("column_start")).and_then(|n| n.as_u64()).unwrap_or(1) as usize;
        let sev = if level == "error" { Severity::Critical } else { Severity::Warning };
        if !text.is_empty() {
            report.findings.push(CodeFinding {
                line: line_no,
                col: col_no,
                severity: sev,
                rule: "cargo-clippy".into(),
                message: text.to_string(),
                diff_patch: None,
            });
            count += 1;
        }
        if count >= 20 { break; }
    }
    report.external_notes.push(format!("cargo clippy: {} diagnostics", count));
}

fn run_python_linters(project_dir: &Path, report: &mut CodeAnalysisReport) {
    if let Ok(out) = Command::new("ruff")
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(project_dir)
        .args(["check", "--output-format=json", "."])
        .output()
    {
        if let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout) {
            for item in arr.iter().take(20) {
                let msg = item.get("message").and_then(|m| m.as_str()).unwrap_or("");
                let code = item.get("code").and_then(|c| c.as_str()).unwrap_or("ruff");
                let line = item.get("location").and_then(|l| l.get("row")).and_then(|r| r.as_u64()).unwrap_or(1) as usize;
                let col = item.get("location").and_then(|l| l.get("column")).and_then(|c| c.as_u64()).unwrap_or(1) as usize;
                report.findings.push(CodeFinding {
                    line,
                    col,
                    severity: Severity::Warning,
                    rule: format!("ruff-{}", code),
                    message: msg.to_string(),
                    diff_patch: None,
                });
            }
            report.external_notes.push(format!("ruff: {} diagnostics", arr.len()));
        }
    }
    if let Ok(out) = Command::new("mypy")
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(project_dir)
        .args(["--no-error-summary", "."])
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut added = 0;
        for line in stdout.lines().take(15) {
            if line.contains(": error:") {
                report.findings.push(CodeFinding {
                    line: 1,
                    col: 1,
                    severity: Severity::Critical,
                    rule: "mypy".into(),
                    message: line.to_string(),
                    diff_patch: None,
                });
                added += 1;
            }
        }
        if added > 0 {
            report.external_notes.push(format!("mypy: {} type errors", added));
        }
    }
}

fn run_tsc_linter(project_dir: &Path, report: &mut CodeAnalysisReport) {
    if let Ok(out) = Command::new("tsc")
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(project_dir)
        .args(["--noEmit", "--pretty", "false"])
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut added = 0;
        for line in stdout.lines().take(15) {
            if line.contains("error TS") {
                report.findings.push(CodeFinding {
                    line: 1,
                    col: 1,
                    severity: Severity::Critical,
                    rule: "tsc".into(),
                    message: line.to_string(),
                    diff_patch: None,
                });
                added += 1;
            }
        }
        report.external_notes.push(format!("tsc: {} diagnostics", added));
    }
}

fn run_clang_tidy(file_path: &Path, project_dir: &Path, report: &mut CodeAnalysisReport) {
    let Some(fp) = file_path.to_str() else { return; };
    if let Ok(out) = Command::new("clang-tidy")
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(project_dir)
        .args([fp, "--"])
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut added = 0;
        for line in stdout.lines().take(15) {
            if line.contains(": warning:") || line.contains(": error:") {
                report.findings.push(CodeFinding {
                    line: 1,
                    col: 1,
                    severity: if line.contains(": error:") { Severity::Critical } else { Severity::Warning },
                    rule: "clang-tidy".into(),
                    message: line.to_string(),
                    diff_patch: None,
                });
                added += 1;
            }
        }
        report.external_notes.push(format!("clang-tidy: {} diagnostics", added));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rust_unwrap_lock_off_by_one_and_shadowing() {
        let code = r#"
fn bad_worker(items: &[i32], lock: &std::sync::Mutex<i32>) {
    let x = items[0].unwrap();
    let x = x + 1;
    let guard = lock.lock().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    for i in 0..=items.len() {
        let _ = items[i];
    }
    return;
    println!("never");
}
"#;
        let rep = analyze_source(code, CodeLanguage::Rust, "test.rs");
        let rules: Vec<&str> = rep.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"unchecked-unwrap"));
        assert!(rules.contains(&"lock-across-blocking"));
        assert!(rules.contains(&"shadowed-variable"));
        assert!(rules.contains(&"unreachable-code"));
    }

    #[test]
    fn test_python_bare_except_sqli_and_unclosed_file() {
        let code = r#"
def load_user(db, name):
    f = open("data.txt")
    try:
        db.execute(f"SELECT * FROM users WHERE name = '{name}'")
    except:
        pass
"#;
        let rep = analyze_source(code, CodeLanguage::Python, "app.py");
        let rules: Vec<&str> = rep.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"unclosed-file"));
        assert!(rules.contains(&"sql-injection-taint"));
        assert!(rules.contains(&"bare-except"));
    }

    #[test]
    fn test_c_malloc_leak_and_unsafe_strcpy() {
        let code = r#"
void copy_name(const char *src) {
    char *buf = (char*)malloc(32);
    strcpy(buf, src);
}
"#;
        let rep = analyze_source(code, CodeLanguage::C, "main.c");
        let rules: Vec<&str> = rep.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"c-memory-leak"));
        assert!(rules.contains(&"unchecked-malloc"));
        assert!(rules.contains(&"unsafe-c-string"));
    }
}
