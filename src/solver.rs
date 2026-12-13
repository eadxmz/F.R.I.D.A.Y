use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct SolveResult {
    pub summary: String,
    pub answer: String,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Num(f64),
    Sym(String),
    Neg(Box<Expr>),
    Add(Box<Expr>, Box<Expr>),
    Sub(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    Div(Box<Expr>, Box<Expr>),
    Pow(Box<Expr>, Box<Expr>),
    Call(String, Box<Expr>),
}

pub fn try_solve(raw: &str) -> Option<SolveResult> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    // 1. Chemistry equation balancer: "balance Fe + O2 -> Fe2O3"
    if let Some(eq) = strip_any_prefix(&lower, trimmed, &["balance ", "balance equation "]) {
        if eq.contains("->") || eq.contains('=') {
            if let Ok(res) = balance_chemical_equation(eq) {
                return Some(res);
            }
        }
    }

    // 2. Molar mass / stoichiometry: "molar mass H2SO4" / "mass of Ca(OH)2"
    if let Some(formula) = strip_any_prefix(
        &lower,
        trimmed,
        &["molar mass of ", "molar mass ", "molecular weight ", "mw "],
    ) {
        if let Ok(res) = compute_molar_mass(formula.trim()) {
            return Some(res);
        }
    }

    // 3. Unit conversion: "convert 100 km/h to m/s" or "100 km/h in m/s"
    if let Some(res) = try_unit_conversion(trimmed) {
        return Some(res);
    }

    // 4. Physical constants lookup
    if lower.starts_with("constant ") || lower.starts_with("constants") || lower.starts_with("physics constant") {
        return Some(lookup_physical_constant(&lower));
    }

    // 5. Statistics: "stats 1, 2, 3, 4"
    if let Some(nums_str) = strip_any_prefix(&lower, trimmed, &["stats ", "statistics ", "mean ", "stddev "]) {
        if let Ok(res) = compute_statistics(nums_str) {
            return Some(res);
        }
    }

    // 6. Matrix / Vector algebra
    if lower.starts_with("det ") || lower.starts_with("inv ") || lower.starts_with("dot ") || lower.starts_with("cross ") || lower.starts_with("norm ") {
        if let Ok(res) = solve_linear_algebra(trimmed) {
            return Some(res);
        }
    }

    // 7. Symbolic Derivative: "diff ...", "d/dx ...", "derivative of ..."
    if let Some((var, expr_str)) = parse_diff_request(trimmed) {
        if let Ok(expr) = parse_expr(expr_str) {
            return Some(differentiate_with_steps(&expr, &var));
        }
    }

    // 8. Integral: "integrate ... from a to b", "integrate ... dx"
    if let Some(res) = try_integral_request(trimmed) {
        return Some(res);
    }

    // 9. Equation solver: "solve ...", or any expression containing '=' (not starting with '=')
    if let Some(eq_str) = strip_any_prefix(&lower, trimmed, &["solve "]) {
        if let Ok(res) = solve_equation_or_system(eq_str) {
            return Some(res);
        }
    } else if !trimmed.starts_with('=') && trimmed.contains('=') && !trimmed.contains("->") {
        if let Ok(res) = solve_equation_or_system(trimmed) {
            return Some(res);
        }
    }

    // 10. Simplification / Evaluation ("= expr", "calc expr", "simplify expr", or pure math expression)
    let expr_candidate = if let Some(rest) = trimmed.strip_prefix('=') {
        rest.trim()
    } else if let Some(rest) = strip_any_prefix(&lower, trimmed, &["calc ", "eval ", "simplify ", "calculate "]) {
        rest.trim()
    } else if looks_like_math_expression(trimmed) {
        trimmed
    } else {
        return None;
    };

    if let Ok(expr) = parse_expr(expr_candidate) {
        let vars = collect_vars(&expr);
        if vars.is_empty() {
            if let Some(val) = eval_expr(&expr, &BTreeMap::new()) {
                if val.is_finite() {
                    let fmt = format_num(val);
                    let simplified = simplify(&expr);
                    return Some(SolveResult {
                        summary: format!("= {}", fmt),
                        answer: fmt.clone(),
                        steps: vec![
                            format!("Input: {}", expr_candidate),
                            format!("Parsed: {}", format_expr(&expr)),
                            format!("Simplified: {}", format_expr(&simplified)),
                            format!("Result: {}", fmt),
                        ],
                    });
                }
            }
        } else {
            let simp = simplify(&expr);
            let formatted = format_expr(&simp);
            return Some(SolveResult {
                summary: format!("= {}", formatted),
                answer: formatted.clone(),
                steps: vec![
                    format!("Expression: {}", format_expr(&expr)),
                    format!("Simplified: {}", formatted),
                ],
            });
        }
    }

    None
}

fn strip_any_prefix<'a>(lower: &str, orig: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for p in prefixes {
        if lower.starts_with(p) {
            return Some(&orig[p.len()..]);
        }
    }
    None
}

fn looks_like_math_expression(s: &str) -> bool {
    let lower = s.to_lowercase();
    let has_digit = s.chars().any(|c| c.is_ascii_digit());
    let has_op = s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '!'));
    let has_fn = ["sin(", "cos(", "tan(", "sqrt(", "ln(", "log(", "log10(", "exp(", "abs("]
        .iter()
        .any(|f| lower.contains(f));
    if !has_op && !has_fn {
        return false;
    }
    if !(has_digit || has_fn) {
        return false;
    }
    // Reject obvious URLs / file paths
    if lower.contains("://") || lower.contains('\\') || lower.contains(".com") || lower.contains(".rs") || lower.contains(".py") {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '*' | '/' | '^' | '(' | ')' | '.' | ' ' | '!' | ','))
}

// ---------------- Tokenizer & Parser ----------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Bang,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut raw = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) {
            let start = i;
            let mut seen_dot = false;
            while i < chars.len() && (chars[i].is_ascii_digit() || (chars[i] == '.' && !seen_dot)) {
                if chars[i] == '.' {
                    seen_dot = true;
                }
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let save = i;
                i += 1;
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    i += 1;
                }
                if i < chars.len() && chars[i].is_ascii_digit() {
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save;
                }
            }
            let s: String = chars[start..i].iter().collect();
            let v: f64 = s.parse().map_err(|_| format!("Invalid number '{}'", s))?;
            raw.push(Tok::Num(v));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            raw.push(Tok::Ident(name));
            continue;
        }
        let tok = match c {
            '+' => Tok::Plus,
            '-' | '−' => Tok::Minus,
            '*' | '×' => Tok::Star,
            '/' | '÷' => Tok::Slash,
            '^' => Tok::Caret,
            '!' => Tok::Bang,
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            other => return Err(format!("Unexpected character '{}'", other)),
        };
        raw.push(tok);
        i += 1;
    }

    // Insert implicit multiplication: Num Ident, Num LParen, RParen LParen, RParen Ident, RParen Num, Ident LParen (only if not function)
    let mut out = Vec::with_capacity(raw.len() * 2);
    for idx in 0..raw.len() {
        let cur = raw[idx].clone();
        if let Some(prev) = out.last() {
            let need_mul = match (prev, &cur) {
                (Tok::Num(_), Tok::Ident(_)) => true,
                (Tok::Num(_), Tok::LParen) => true,
                (Tok::RParen, Tok::LParen) => true,
                (Tok::RParen, Tok::Num(_)) => true,
                (Tok::RParen, Tok::Ident(_)) => true,
                (Tok::Bang, Tok::Num(_)) | (Tok::Bang, Tok::Ident(_)) | (Tok::Bang, Tok::LParen) => true,
                (Tok::Ident(name), Tok::LParen) => !is_known_fn(name),
                (Tok::Ident(name), Tok::Num(_)) => !is_known_fn(name),
                _ => false,
            };
            if need_mul {
                out.push(Tok::Star);
            }
        }
        out.push(cur);
    }
    Ok(out)
}

fn is_known_fn(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh"
            | "ln" | "log" | "log10" | "log2" | "exp" | "sqrt" | "cbrt" | "abs" | "floor" | "ceil"
    )
}

pub fn parse_expr(input: &str) -> Result<Expr, String> {
    let toks = tokenize(input)?;
    if toks.is_empty() {
        return Err("Empty expression".into());
    }
    let mut pos = 0;
    let expr = parse_add_sub(&toks, &mut pos)?;
    if pos != toks.len() {
        return Err("Unexpected trailing tokens".into());
    }
    Ok(expr)
}

fn parse_add_sub(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    let mut lhs = parse_mul_div(t, pos)?;
    while *pos < t.len() {
        match t[*pos] {
            Tok::Plus => {
                *pos += 1;
                let rhs = parse_mul_div(t, pos)?;
                lhs = Expr::Add(Box::new(lhs), Box::new(rhs));
            }
            Tok::Minus => {
                *pos += 1;
                let rhs = parse_mul_div(t, pos)?;
                lhs = Expr::Sub(Box::new(lhs), Box::new(rhs));
            }
            _ => break,
        }
    }
    Ok(lhs)
}

fn parse_mul_div(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    let mut lhs = parse_pow(t, pos)?;
    while *pos < t.len() {
        match t[*pos] {
            Tok::Star => {
                *pos += 1;
                let rhs = parse_pow(t, pos)?;
                lhs = Expr::Mul(Box::new(lhs), Box::new(rhs));
            }
            Tok::Slash => {
                *pos += 1;
                let rhs = parse_pow(t, pos)?;
                lhs = Expr::Div(Box::new(lhs), Box::new(rhs));
            }
            _ => break,
        }
    }
    Ok(lhs)
}

fn parse_pow(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    let base = parse_unary(t, pos)?;
    if *pos < t.len() && t[*pos] == Tok::Caret {
        *pos += 1;
        let exp = parse_pow(t, pos)?;
        Ok(Expr::Pow(Box::new(base), Box::new(exp)))
    } else {
        Ok(base)
    }
}

fn parse_unary(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    if *pos < t.len() {
        match t[*pos] {
            Tok::Minus => {
                *pos += 1;
                return Ok(Expr::Neg(Box::new(parse_unary(t, pos)?)));
            }
            Tok::Plus => {
                *pos += 1;
                return parse_unary(t, pos);
            }
            _ => {}
        }
    }
    parse_postfix(t, pos)
}

fn parse_postfix(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    let mut base = parse_primary(t, pos)?;
    while *pos < t.len() && t[*pos] == Tok::Bang {
        *pos += 1;
        base = Expr::Call("fact".into(), Box::new(base));
    }
    Ok(base)
}

fn parse_primary(t: &[Tok], pos: &mut usize) -> Result<Expr, String> {
    if *pos >= t.len() {
        return Err("Unexpected end of expression".into());
    }
    match &t[*pos] {
        Tok::Num(v) => {
            *pos += 1;
            Ok(Expr::Num(*v))
        }
        Tok::Ident(name) => {
            let name_owned = name.clone();
            *pos += 1;
            if *pos < t.len() && t[*pos] == Tok::LParen && is_known_fn(&name_owned) {
                *pos += 1;
                let arg = parse_add_sub(t, pos)?;
                if *pos >= t.len() || t[*pos] != Tok::RParen {
                    return Err(format!("Missing ')' after {}()", name_owned));
                }
                *pos += 1;
                return Ok(Expr::Call(name_owned.to_lowercase(), Box::new(arg)));
            }
            // Constants
            match name_owned.to_lowercase().as_str() {
                "pi" => Ok(Expr::Num(std::f64::consts::PI)),
                "tau" => Ok(Expr::Num(std::f64::consts::TAU)),
                "e" => Ok(Expr::Num(std::f64::consts::E)),
                "phi" => Ok(Expr::Num((1.0 + 5.0_f64.sqrt()) / 2.0)),
                _ => Ok(Expr::Sym(name_owned)),
            }
        }
        Tok::LParen => {
            *pos += 1;
            let inner = parse_add_sub(t, pos)?;
            if *pos >= t.len() || t[*pos] != Tok::RParen {
                return Err("Missing closing ')'".into());
            }
            *pos += 1;
            Ok(inner)
        }
        other => Err(format!("Unexpected token {:?}", other)),
    }
}

pub fn collect_vars(expr: &Expr) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    fn walk(e: &Expr, set: &mut BTreeSet<String>) {
        match e {
            Expr::Num(_) => {}
            Expr::Sym(s) => {
                set.insert(s.clone());
            }
            Expr::Neg(a) | Expr::Call(_, a) => walk(a, set),
            Expr::Add(a, b) | Expr::Sub(a, b) | Expr::Mul(a, b) | Expr::Div(a, b) | Expr::Pow(a, b) => {
                walk(a, set);
                walk(b, set);
            }
        }
    }
    walk(expr, &mut set);
    set
}

pub fn eval_expr(expr: &Expr, vars: &BTreeMap<String, f64>) -> Option<f64> {
    match expr {
        Expr::Num(n) => Some(*n),
        Expr::Sym(s) => vars.get(s).copied(),
        Expr::Neg(a) => Some(-eval_expr(a, vars)?),
        Expr::Add(a, b) => Some(eval_expr(a, vars)? + eval_expr(b, vars)?),
        Expr::Sub(a, b) => Some(eval_expr(a, vars)? - eval_expr(b, vars)?),
        Expr::Mul(a, b) => Some(eval_expr(a, vars)? * eval_expr(b, vars)?),
        Expr::Div(a, b) => {
            let d = eval_expr(b, vars)?;
            if d.abs() < 1e-15 { None } else { Some(eval_expr(a, vars)? / d) }
        }
        Expr::Pow(a, b) => {
            let base = eval_expr(a, vars)?;
            let exp = eval_expr(b, vars)?;
            let v = base.powf(exp);
            v.is_finite().then_some(v)
        }
        Expr::Call(name, a) => {
            let v = eval_expr(a, vars)?;
            let out = match name.as_str() {
                "sin" => v.sin(),
                "cos" => v.cos(),
                "tan" => v.tan(),
                "asin" => v.asin(),
                "acos" => v.acos(),
                "atan" => v.atan(),
                "sinh" => v.sinh(),
                "cosh" => v.cosh(),
                "tanh" => v.tanh(),
                "ln" => if v > 0.0 { v.ln() } else { return None; },
                "log" | "log10" => if v > 0.0 { v.log10() } else { return None; },
                "log2" => if v > 0.0 { v.log2() } else { return None; },
                "exp" => v.exp(),
                "sqrt" => if v >= 0.0 { v.sqrt() } else { return None; },
                "cbrt" => v.cbrt(),
                "abs" => v.abs(),
                "floor" => v.floor(),
                "ceil" => v.ceil(),
                "fact" => {
                    if v < 0.0 || v > 170.0 || v.fract().abs() > 1e-9 {
                        return None;
                    }
                    let n = v.round() as u64;
                    (1..=n).fold(1.0_f64, |acc, k| acc * k as f64)
                }
                _ => return None,
            };
            out.is_finite().then_some(out)
        }
    }
}

pub fn simplify(expr: &Expr) -> Expr {
    match expr {
        Expr::Num(_) | Expr::Sym(_) => expr.clone(),
        Expr::Neg(inner) => match simplify(inner) {
            Expr::Num(n) => Expr::Num(-n),
            Expr::Neg(x) => *x,
            other => Expr::Neg(Box::new(other)),
        },
        Expr::Add(a, b) => {
            let l = simplify(a);
            let r = simplify(b);
            match (&l, &r) {
                (Expr::Num(x), Expr::Num(y)) => Expr::Num(x + y),
                (Expr::Num(x), _) if x.abs() < 1e-12 => r,
                (_, Expr::Num(y)) if y.abs() < 1e-12 => l,
                _ if l == r => simplify(&Expr::Mul(Box::new(Expr::Num(2.0)), Box::new(l))),
                _ => Expr::Add(Box::new(l), Box::new(r)),
            }
        }
        Expr::Sub(a, b) => {
            let l = simplify(a);
            let r = simplify(b);
            match (&l, &r) {
                (Expr::Num(x), Expr::Num(y)) => Expr::Num(x - y),
                (_, Expr::Num(y)) if y.abs() < 1e-12 => l,
                (Expr::Num(x), _) if x.abs() < 1e-12 => simplify(&Expr::Neg(Box::new(r))),
                _ if l == r => Expr::Num(0.0),
                _ => Expr::Sub(Box::new(l), Box::new(r)),
            }
        }
        Expr::Mul(a, b) => {
            let l = simplify(a);
            let r = simplify(b);
            match (&l, &r) {
                (Expr::Num(x), Expr::Num(y)) => Expr::Num(x * y),
                (Expr::Num(x), _) | (_, Expr::Num(x)) if x.abs() < 1e-12 => Expr::Num(0.0),
                (Expr::Num(x), _) if (x - 1.0).abs() < 1e-12 => r,
                (_, Expr::Num(y)) if (y - 1.0).abs() < 1e-12 => l,
                (Expr::Num(x), _) if (x + 1.0).abs() < 1e-12 => simplify(&Expr::Neg(Box::new(r))),
                (_, Expr::Num(y)) if (y + 1.0).abs() < 1e-12 => simplify(&Expr::Neg(Box::new(l))),
                // Combine numeric factor: 2 * (3 * x) -> 6 * x
                (Expr::Num(c1), Expr::Mul(box_c2, inner)) | (Expr::Mul(box_c2, inner), Expr::Num(c1)) => {
                    if let Expr::Num(c2) = box_c2.as_ref() {
                        simplify(&Expr::Mul(Box::new(Expr::Num(c1 * c2)), inner.clone()))
                    } else {
                        Expr::Mul(Box::new(l), Box::new(r))
                    }
                }
                _ => Expr::Mul(Box::new(l), Box::new(r)),
            }
        }
        Expr::Div(a, b) => {
            let l = simplify(a);
            let r = simplify(b);
            match (&l, &r) {
                (Expr::Num(x), Expr::Num(y)) if y.abs() > 1e-12 => Expr::Num(x / y),
                (Expr::Num(x), _) if x.abs() < 1e-12 => Expr::Num(0.0),
                (_, Expr::Num(y)) if (y - 1.0).abs() < 1e-12 => l,
                _ if l == r => Expr::Num(1.0),
                _ => Expr::Div(Box::new(l), Box::new(r)),
            }
        }
        Expr::Pow(a, b) => {
            let l = simplify(a);
            let r = simplify(b);
            match (&l, &r) {
                (Expr::Num(x), Expr::Num(y)) => Expr::Num(x.powf(*y)),
                (_, Expr::Num(y)) if y.abs() < 1e-12 => Expr::Num(1.0),
                (_, Expr::Num(y)) if (y - 1.0).abs() < 1e-12 => l,
                (Expr::Num(x), _) if x.abs() < 1e-12 => Expr::Num(0.0),
                _ => Expr::Pow(Box::new(l), Box::new(r)),
            }
        }
        Expr::Call(name, arg) => {
            let inner = simplify(arg);
            if let Expr::Num(v) = inner {
                if let Some(res) = eval_expr(&Expr::Call(name.clone(), Box::new(Expr::Num(v))), &BTreeMap::new()) {
                    return Expr::Num(res);
                }
            }
            Expr::Call(name.clone(), Box::new(inner))
        }
    }
}

pub fn format_num(v: f64) -> String {
    if v.abs() < 1e-12 {
        return "0".to_string();
    }
    if v.fract().abs() < 1e-9 && v.abs() < 1e14 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{:.8}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn format_expr(e: &Expr) -> String {
    match e {
        Expr::Num(v) => format_num(*v),
        Expr::Sym(s) => s.clone(),
        Expr::Neg(a) => format!("-{}", wrap_if_compound(a)),
        Expr::Add(a, b) => format!("{} + {}", format_expr(a), format_expr(b)),
        Expr::Sub(a, b) => format!("{} - {}", format_expr(a), wrap_add(b)),
        Expr::Mul(a, b) => match (a.as_ref(), b.as_ref()) {
            (Expr::Num(c), Expr::Sym(s)) => format!("{}{}", format_num(*c), s),
            (Expr::Num(c), Expr::Pow(base, exp)) => format!("{}{}^{}", format_num(*c), wrap_pow(base), wrap_pow(exp)),
            _ => format!("{} * {}", wrap_add(a), wrap_add(b)),
        },
        Expr::Div(a, b) => format!("{} / {}", wrap_add(a), wrap_mul(b)),
        Expr::Pow(a, b) => format!("{}^{}", wrap_pow(a), wrap_pow(b)),
        Expr::Call(name, a) => format!("{}({})", name, format_expr(a)),
    }
}

fn wrap_if_compound(e: &Expr) -> String {
    match e {
        Expr::Num(_) | Expr::Sym(_) | Expr::Call(_, _) => format_expr(e),
        _ => format!("({})", format_expr(e)),
    }
}
fn wrap_add(e: &Expr) -> String {
    match e {
        Expr::Add(_, _) | Expr::Sub(_, _) => format!("({})", format_expr(e)),
        _ => format_expr(e),
    }
}
fn wrap_mul(e: &Expr) -> String {
    match e {
        Expr::Add(_, _) | Expr::Sub(_, _) | Expr::Mul(_, _) | Expr::Div(_, _) => format!("({})", format_expr(e)),
        _ => format_expr(e),
    }
}
fn wrap_pow(e: &Expr) -> String {
    match e {
        Expr::Num(v) if *v >= 0.0 => format_num(*v),
        Expr::Sym(s) => s.clone(),
        Expr::Call(_, _) => format_expr(e),
        _ => format!("({})", format_expr(e)),
    }
}

// ---------------- Symbolic Differentiation & Integration ----------------

fn parse_diff_request(raw: &str) -> Option<(String, &str)> {
    let lower = raw.to_lowercase();
    if let Some(rest) = strip_any_prefix(&lower, raw, &["d/dx ", "diff ", "differentiate ", "derivative of ", "derivative "]) {
        let var = if lower.starts_with("d/dt ") { "t" } else { "x" };
        let clean = rest.trim().trim_end_matches(" with respect to x").trim();
        return Some((var.to_string(), clean));
    }
    if lower.starts_with("d/d") && raw.len() > 5 {
        let ch = raw.chars().nth(3)?;
        if ch.is_ascii_alphabetic() && raw.chars().nth(4) == Some(' ') {
            return Some((ch.to_string(), raw[5..].trim()));
        }
    }
    None
}

pub fn differentiate(expr: &Expr, var: &str) -> Expr {
    let raw = match expr {
        Expr::Num(_) => Expr::Num(0.0),
        Expr::Sym(s) => Expr::Num(if s == var { 1.0 } else { 0.0 }),
        Expr::Neg(a) => Expr::Neg(Box::new(differentiate(a, var))),
        Expr::Add(a, b) => Expr::Add(Box::new(differentiate(a, var)), Box::new(differentiate(b, var))),
        Expr::Sub(a, b) => Expr::Sub(Box::new(differentiate(a, var)), Box::new(differentiate(b, var))),
        Expr::Mul(a, b) => Expr::Add(
            Box::new(Expr::Mul(Box::new(differentiate(a, var)), b.clone())),
            Box::new(Expr::Mul(a.clone(), Box::new(differentiate(b, var)))),
        ),
        Expr::Div(u, v) => Expr::Div(
            Box::new(Expr::Sub(
                Box::new(Expr::Mul(Box::new(differentiate(u, var)), v.clone())),
                Box::new(Expr::Mul(u.clone(), Box::new(differentiate(v, var)))),
            )),
            Box::new(Expr::Pow(v.clone(), Box::new(Expr::Num(2.0)))),
        ),
        Expr::Pow(base, exp) => {
            if !collect_vars(exp).contains(var) {
                // Power + chain rule: exp * base^(exp - 1) * base'
                Expr::Mul(
                    Box::new(Expr::Mul(
                        exp.clone(),
                        Box::new(Expr::Pow(
                            base.clone(),
                            Box::new(Expr::Sub(exp.clone(), Box::new(Expr::Num(1.0)))),
                        )),
                    )),
                    Box::new(differentiate(base, var)),
                )
            } else if !collect_vars(base).contains(var) {
                // a^u * ln(a) * u'
                Expr::Mul(
                    Box::new(Expr::Mul(
                        Box::new(expr.clone()),
                        Box::new(Expr::Call("ln".into(), base.clone())),
                    )),
                    Box::new(differentiate(exp, var)),
                )
            } else {
                // f^g -> f^g * (g' * ln(f) + g * f'/f)
                Expr::Mul(
                    Box::new(expr.clone()),
                    Box::new(Expr::Add(
                        Box::new(Expr::Mul(
                            Box::new(differentiate(exp, var)),
                            Box::new(Expr::Call("ln".into(), base.clone())),
                        )),
                        Box::new(Expr::Mul(
                            exp.clone(),
                            Box::new(Expr::Div(Box::new(differentiate(base, var)), base.clone())),
                        )),
                    )),
                )
            }
        }
        Expr::Call(name, u) => {
            let du = differentiate(u, var);
            let outer = match name.as_str() {
                "sin" => Expr::Call("cos".into(), u.clone()),
                "cos" => Expr::Neg(Box::new(Expr::Call("sin".into(), u.clone()))),
                "tan" => Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Pow(Box::new(Expr::Call("cos".into(), u.clone())), Box::new(Expr::Num(2.0)))),
                ),
                "exp" => Expr::Call("exp".into(), u.clone()),
                "ln" => Expr::Div(Box::new(Expr::Num(1.0)), u.clone()),
                "log" | "log10" => Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Mul(u.clone(), Box::new(Expr::Num(10.0_f64.ln())))),
                ),
                "sqrt" => Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Mul(Box::new(Expr::Num(2.0)), Box::new(Expr::Call("sqrt".into(), u.clone())))),
                ),
                "asin" => Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Call(
                        "sqrt".into(),
                        Box::new(Expr::Sub(Box::new(Expr::Num(1.0)), Box::new(Expr::Pow(u.clone(), Box::new(Expr::Num(2.0)))))),
                    )),
                ),
                "acos" => Expr::Neg(Box::new(Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Call(
                        "sqrt".into(),
                        Box::new(Expr::Sub(Box::new(Expr::Num(1.0)), Box::new(Expr::Pow(u.clone(), Box::new(Expr::Num(2.0)))))),
                    )),
                ))),
                "atan" => Expr::Div(
                    Box::new(Expr::Num(1.0)),
                    Box::new(Expr::Add(Box::new(Expr::Num(1.0)), Box::new(Expr::Pow(u.clone(), Box::new(Expr::Num(2.0)))))),
                ),
                _ => Expr::Num(0.0),
            };
            Expr::Mul(Box::new(outer), Box::new(du))
        }
    };
    simplify(&raw)
}

fn differentiate_with_steps(expr: &Expr, var: &str) -> SolveResult {
    let simp_in = simplify(expr);
    let deriv = differentiate(&simp_in, var);
    let formatted = format_expr(&deriv);
    SolveResult {
        summary: format!("d/d{} = {}", var, formatted),
        answer: formatted.clone(),
        steps: vec![
            format!("Function: f({}) = {}", var, format_expr(&simp_in)),
            format!("Apply symbolic differentiation rules w.r.t. '{}'", var),
            format!("f'({}) = {}", var, formatted),
        ],
    }
}

fn try_integral_request(raw: &str) -> Option<SolveResult> {
    let lower = raw.to_lowercase();
    let rest = strip_any_prefix(&lower, raw, &["integrate ", "integral of ", "integral "])?;
    let clean = rest.trim().trim_end_matches(" dx").trim_end_matches(" dt").trim();

    if let Some((expr_part, bounds)) = clean.split_once(" from ") {
        if let Some((a_s, b_s)) = bounds.split_once(" to ") {
            let expr = parse_expr(expr_part.trim()).ok()?;
            let a = eval_expr(&parse_expr(a_s.trim()).ok()?, &BTreeMap::new())?;
            let b = eval_expr(&parse_expr(b_s.trim()).ok()?, &BTreeMap::new())?;
            let var = collect_vars(&expr).into_iter().next().unwrap_or_else(|| "x".into());
            let val = simpson_integrate(&expr, &var, a, b, 1000)?;
            let fmt = format_num(val);
            let mut steps = vec![
                format!("Definite integral: ∫({}) d{} from {} to {}", format_expr(&expr), var, format_num(a), format_num(b)),
                "Method: Composite Simpson's Rule (N = 1000 subintervals)".into(),
            ];
            if let Some(anti) = symbolic_antiderivative(&expr, &var) {
                steps.push(format!("Antiderivative: F({}) = {}", var, format_expr(&simplify(&anti))));
            }
            steps.push(format!("Value ≈ {}", fmt));
            return Some(SolveResult {
                summary: format!("∫ = {}", fmt),
                answer: fmt,
                steps,
            });
        }
    }

    let expr = parse_expr(clean).ok()?;
    let var = collect_vars(&expr).into_iter().next().unwrap_or_else(|| "x".into());
    if let Some(anti) = symbolic_antiderivative(&expr, &var) {
        let simp = simplify(&anti);
        let fmt = format!("{} + C", format_expr(&simp));
        return Some(SolveResult {
            summary: format!("∫ = {}", fmt),
            answer: fmt.clone(),
            steps: vec![
                format!("Integrand: ∫({}) d{}", format_expr(&expr), var),
                format!("Result: {}", fmt),
            ],
        });
    }
    None
}

fn symbolic_antiderivative(expr: &Expr, var: &str) -> Option<Expr> {
    match expr {
        Expr::Num(c) => Some(Expr::Mul(Box::new(Expr::Num(*c)), Box::new(Expr::Sym(var.into())))),
        Expr::Sym(s) if s == var => Some(Expr::Div(
            Box::new(Expr::Pow(Box::new(Expr::Sym(var.into())), Box::new(Expr::Num(2.0)))),
            Box::new(Expr::Num(2.0)),
        )),
        Expr::Neg(a) => Some(Expr::Neg(Box::new(symbolic_antiderivative(a, var)?))),
        Expr::Add(a, b) => Some(Expr::Add(
            Box::new(symbolic_antiderivative(a, var)?),
            Box::new(symbolic_antiderivative(b, var)?),
        )),
        Expr::Sub(a, b) => Some(Expr::Sub(
            Box::new(symbolic_antiderivative(a, var)?),
            Box::new(symbolic_antiderivative(b, var)?),
        )),
        Expr::Mul(a, b) => {
            if collect_vars(a).is_empty() {
                Some(Expr::Mul(a.clone(), Box::new(symbolic_antiderivative(b, var)?)))
            } else if collect_vars(b).is_empty() {
                Some(Expr::Mul(b.clone(), Box::new(symbolic_antiderivative(a, var)?)))
            } else {
                None
            }
        }
        Expr::Pow(base, exp) => {
            if matches!(base.as_ref(), Expr::Sym(s) if s == var) && collect_vars(exp).is_empty() {
                let n = eval_expr(exp, &BTreeMap::new())?;
                if (n + 1.0).abs() < 1e-12 {
                    return Some(Expr::Call("ln".into(), Box::new(Expr::Call("abs".into(), Box::new(Expr::Sym(var.into()))))));
                }
                return Some(Expr::Div(
                    Box::new(Expr::Pow(Box::new(Expr::Sym(var.into())), Box::new(Expr::Num(n + 1.0)))),
                    Box::new(Expr::Num(n + 1.0)),
                ));
            }
            None
        }
        Expr::Call(name, arg) => {
            if matches!(arg.as_ref(), Expr::Sym(s) if s == var) {
                match name.as_str() {
                    "sin" => Some(Expr::Neg(Box::new(Expr::Call("cos".into(), arg.clone())))),
                    "cos" => Some(Expr::Call("sin".into(), arg.clone())),
                    "exp" => Some(Expr::Call("exp".into(), arg.clone())),
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn simpson_integrate(expr: &Expr, var: &str, a: f64, b: f64, n: usize) -> Option<f64> {
    let steps = if n % 2 == 0 { n } else { n + 1 };
    let h = (b - a) / steps as f64;
    let mut vars = BTreeMap::new();
    let mut sum = 0.0;
    for i in 0..=steps {
        let x = a + i as f64 * h;
        vars.insert(var.to_string(), x);
        let y = eval_expr(expr, &vars)?;
        let weight = if i == 0 || i == steps { 1.0 } else if i % 2 == 1 { 4.0 } else { 2.0 };
        sum += weight * y;
    }
    Some(sum * h / 3.0)
}

// ---------------- Equation & System Solver ----------------

fn solve_equation_or_system(raw: &str) -> Result<SolveResult, String> {
    let parts: Vec<&str> = raw.split(&[',', ';'][..]).map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if parts.len() == 2 && parts[0].contains('=') && parts[1].contains('=') {
        return solve_2x2_system(parts[0], parts[1]);
    }
    let (lhs_s, rhs_s) = raw.split_once('=').ok_or("Expected '=' in equation")?;
    let lhs = parse_expr(lhs_s.trim())?;
    let rhs = parse_expr(rhs_s.trim())?;
    let diff = simplify(&Expr::Sub(Box::new(lhs.clone()), Box::new(rhs.clone())));
    let vars = collect_vars(&diff);
    if vars.is_empty() {
        let val = eval_expr(&diff, &BTreeMap::new()).unwrap_or(1.0);
        let eq_true = val.abs() < 1e-9;
        return Ok(SolveResult {
            summary: format!("Identity: {}", eq_true),
            answer: eq_true.to_string(),
            steps: vec![format!("{} = {} -> {}", lhs_s.trim(), rhs_s.trim(), eq_true)],
        });
    }
    let var = vars.into_iter().next().unwrap();

    // Check if polynomial up to degree 2 by probing f(0), f(1), f(-1), f(2)
    let f = |v: f64| -> Option<f64> {
        let mut m = BTreeMap::new();
        m.insert(var.clone(), v);
        eval_expr(&diff, &m)
    };

    if let (Some(y0), Some(y1), Some(ym1), Some(y2)) = (f(0.0), f(1.0), f(-1.0), f(2.0)) {
        // Quadratic fit: c = y0, a = (y1 + ym1 - 2*y0)/2, b = (y1 - ym1)/2
        let c = y0;
        let a = (y1 + ym1 - 2.0 * y0) / 2.0;
        let b = (y1 - ym1) / 2.0;
        let pred2 = a * 4.0 + b * 2.0 + c;
        if (pred2 - y2).abs() < 1e-7 {
            if a.abs() < 1e-10 {
                if b.abs() < 1e-10 {
                    return Ok(SolveResult {
                        summary: if c.abs() < 1e-10 { "Infinite solutions".into() } else { "No solution".into() },
                        answer: if c.abs() < 1e-10 { "All real numbers".into() } else { "None".into() },
                        steps: vec![format!("Constant equation {} = 0", format_num(c))],
                    });
                }
                let root = -c / b;
                let ans = format!("{} = {}", var, format_num(root));
                return Ok(SolveResult {
                    summary: ans.clone(),
                    answer: format_num(root),
                    steps: vec![
                        format!("Equation: {} = {}", lhs_s.trim(), rhs_s.trim()),
                        format!("Standard form: {}*{} + {} = 0", format_num(b), var, format_num(c)),
                        format!("Isolate {}: {} = -({}) / ({}) = {}", var, var, format_num(c), format_num(b), format_num(root)),
                    ],
                });
            }

            // Quadratic formula
            let disc = b * b - 4.0 * a * c;
            let mut steps = vec![
                format!("Equation: {} = {}", lhs_s.trim(), rhs_s.trim()),
                format!("Quadratic form: {}*{}^2 + {}*{} + {} = 0", format_num(a), var, format_num(b), var, format_num(c)),
                format!("Discriminant Δ = b² - 4ac = ({})² - 4({})({}) = {}", format_num(b), format_num(a), format_num(c), format_num(disc)),
            ];
            if disc >= 0.0 {
                let s = disc.sqrt();
                let r1 = (-b + s) / (2.0 * a);
                let r2 = (-b - s) / (2.0 * a);
                let ans = if (r1 - r2).abs() < 1e-9 {
                    format!("{} = {}", var, format_num(r1))
                } else {
                    format!("{} = {}, {}", var, format_num(r1), format_num(r2))
                };
                steps.push(format!("Roots: (-b ± √Δ) / 2a -> {}", ans));
                return Ok(SolveResult { summary: ans.clone(), answer: ans, steps });
            } else {
                let real = -b / (2.0 * a);
                let imag = (-disc).sqrt() / (2.0 * a).abs();
                let ans = format!("{} = {} ± {}i", var, format_num(real), format_num(imag));
                steps.push(format!("Complex roots (Δ < 0): {}", ans));
                return Ok(SolveResult { summary: ans.clone(), answer: ans, steps });
            }
        }
    }

    // Numeric root scan + Newton-Raphson for transcendental / higher-order equations
    let mut roots: Vec<f64> = Vec::new();
    let mut prev_x = -50.0;
    let mut prev_y = f(prev_x);
    let step = 0.25;
    let mut x = -50.0 + step;
    while x <= 50.0 {
        let cur_y = f(x);
        if let (Some(py), Some(cy)) = (prev_y, cur_y) {
            if py == 0.0 || (py * cy < 0.0) {
                if let Some(root) = newton_bisect(&f, prev_x, x) {
                    if roots.iter().all(|r| (r - root).abs() > 1e-5) {
                        roots.push(root);
                    }
                }
            }
        }
        prev_x = x;
        prev_y = cur_y;
        x += step;
    }
    if roots.is_empty() {
        for seed in [0.0, 1.0, -1.0, 2.0, 5.0] {
            if let Some(root) = pure_newton(&f, seed) {
                if roots.iter().all(|r| (r - root).abs() > 1e-5) {
                    roots.push(root);
                }
            }
        }
    }
    if roots.is_empty() {
        return Err("No real roots found in [-50, 50]".into());
    }
    let formatted_roots: Vec<String> = roots.iter().take(6).map(|r| format_num(*r)).collect();
    let summary = format!("{} ≈ {}", var, formatted_roots.join(", "));
    Ok(SolveResult {
        summary: summary.clone(),
        answer: formatted_roots.join(", "),
        steps: vec![
            format!("Equation: {} = 0", format_expr(&diff)),
            "Method: Bracket scan [-50, 50] + Newton-Raphson refinement".into(),
            summary,
        ],
    })
}

fn newton_bisect(f: &dyn Fn(f64) -> Option<f64>, mut lo: f64, mut hi: f64) -> Option<f64> {
    let mut flo = f(lo)?;
    let mut x = 0.5 * (lo + hi);
    for _ in 0..60 {
        let fx = f(x)?;
        if fx.abs() < 1e-11 || (hi - lo).abs() < 1e-11 {
            return Some(x);
        }
        if flo * fx <= 0.0 {
            hi = x;
        } else {
            lo = x;
            flo = fx;
        }
        let h = 1e-6;
        let df = (f(x + h)? - f(x - h)?) / (2.0 * h);
        let next = if df.abs() > 1e-12 { x - fx / df } else { 0.5 * (lo + hi) };
        x = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
    }
    Some(x)
}

fn pure_newton(f: &dyn Fn(f64) -> Option<f64>, mut x: f64) -> Option<f64> {
    for _ in 0..50 {
        let fx = f(x)?;
        if fx.abs() < 1e-10 {
            return Some(x);
        }
        let h = 1e-6;
        let df = (f(x + h)? - f(x - h)?) / (2.0 * h);
        if df.abs() < 1e-12 {
            return None;
        }
        x -= fx / df;
    }
    (f(x)?.abs() < 1e-7).then_some(x)
}

fn solve_2x2_system(eq1: &str, eq2: &str) -> Result<SolveResult, String> {
    let parse_side = |s: &str| -> Result<Expr, String> {
        let (l, r) = s.split_once('=').ok_or("Missing '='")?;
        Ok(Expr::Sub(Box::new(parse_expr(l)?), Box::new(parse_expr(r)?)))
    };
    let e1 = parse_side(eq1)?;
    let e2 = parse_side(eq2)?;
    let mut vars = collect_vars(&e1);
    vars.extend(collect_vars(&e2));
    let vlist: Vec<String> = vars.into_iter().collect();
    if vlist.len() != 2 {
        return Err("Expected exactly 2 variables for 2x2 system".into());
    }
    let (vx, vy) = (&vlist[0], &vlist[1]);
    let extract = |e: &Expr| -> Option<(f64, f64, f64)> {
        let mut m = BTreeMap::new();
        m.insert(vx.clone(), 0.0);
        m.insert(vy.clone(), 0.0);
        let c0 = eval_expr(e, &m)?;
        m.insert(vx.clone(), 1.0);
        let a = eval_expr(e, &m)? - c0;
        m.insert(vx.clone(), 0.0);
        m.insert(vy.clone(), 1.0);
        let b = eval_expr(e, &m)? - c0;
        Some((a, b, -c0))
    };
    let (a1, b1, c1) = extract(&e1).ok_or("Could not linearize eq1")?;
    let (a2, b2, c2) = extract(&e2).ok_or("Could not linearize eq2")?;
    let det = a1 * b2 - a2 * b1;
    if det.abs() < 1e-12 {
        return Err("System determinant is zero (parallel or dependent lines)".into());
    }
    let x = (c1 * b2 - c2 * b1) / det;
    let y = (a1 * c2 - a2 * c1) / det;
    let ans = format!("{} = {}, {} = {}", vx, format_num(x), vy, format_num(y));
    Ok(SolveResult {
        summary: ans.clone(),
        answer: ans,
        steps: vec![
            format!("Eq1: {}*{} + {}*{} = {}", format_num(a1), vx, format_num(b1), vy, format_num(c1)),
            format!("Eq2: {}*{} + {}*{} = {}", format_num(a2), vx, format_num(b2), vy, format_num(c2)),
            format!("Cramer's Determinant D = {}", format_num(det)),
            format!("{} = {}, {} = {}", vx, format_num(x), vy, format_num(y)),
        ],
    })
}

// ---------------- Matrix, Vector, Stats ----------------

fn parse_number_list(s: &str) -> Result<Vec<f64>, String> {
    let cleaned = s.replace(['[', ']', '(', ')'], " ");
    let mut vals = Vec::new();
    for tok in cleaned.split(&[',', ' '][..]).filter(|t| !t.is_empty()) {
        vals.push(tok.parse::<f64>().map_err(|_| format!("Invalid number '{}'", tok))?);
    }
    if vals.is_empty() {
        return Err("No numeric values found".into());
    }
    Ok(vals)
}

fn compute_statistics(raw: &str) -> Result<SolveResult, String> {
    let mut vals = parse_number_list(raw)?;
    let n = vals.len() as f64;
    let sum: f64 = vals.iter().sum();
    let mean = sum / n;
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if vals.len() % 2 == 0 {
        0.5 * (vals[vals.len() / 2 - 1] + vals[vals.len() / 2])
    } else {
        vals[vals.len() / 2]
    };
    let var_pop: f64 = vals.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n;
    let var_sample: f64 = if vals.len() > 1 {
        vals.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)
    } else {
        0.0
    };
    let summary = format!(
        "mean={}, median={}, σ={}, min={}, max={}",
        format_num(mean),
        format_num(median),
        format_num(var_pop.sqrt()),
        format_num(vals[0]),
        format_num(vals[vals.len() - 1])
    );
    Ok(SolveResult {
        summary: summary.clone(),
        answer: format_num(mean),
        steps: vec![
            format!("Count (n) = {}, Sum = {}", vals.len(), format_num(sum)),
            format!("Mean (μ) = {}", format_num(mean)),
            format!("Median = {}", format_num(median)),
            format!("Pop StdDev (σ) = {}, Sample StdDev (s) = {}", format_num(var_pop.sqrt()), format_num(var_sample.sqrt())),
            format!("Range = [{} .. {}]", format_num(vals[0]), format_num(vals[vals.len() - 1])),
        ],
    })
}

fn solve_linear_algebra(raw: &str) -> Result<SolveResult, String> {
    let lower = raw.to_lowercase();
    if let Some(rest) = strip_any_prefix(&lower, raw, &["norm "]) {
        let v = parse_number_list(rest)?;
        let mag = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        return Ok(SolveResult {
            summary: format!("‖v‖ = {}", format_num(mag)),
            answer: format_num(mag),
            steps: vec![format!("Euclidean norm √(Σv_i²) = {}", format_num(mag))],
        });
    }
    if let Some(rest) = strip_any_prefix(&lower, raw, &["dot ", "cross "]) {
        let is_cross = lower.starts_with("cross ");
        let bracket_parts: Vec<&str> = rest.split("] [").collect();
        let (a, b) = if bracket_parts.len() == 2 {
            (parse_number_list(bracket_parts[0])?, parse_number_list(bracket_parts[1])?)
        } else {
            let all = parse_number_list(rest)?;
            if all.len() % 2 != 0 {
                return Err("Provide two equal-length vectors".into());
            }
            let mid = all.len() / 2;
            (all[..mid].to_vec(), all[mid..].to_vec())
        };
        if a.len() != b.len() {
            return Err("Vectors must have equal length".into());
        }
        if is_cross {
            if a.len() != 3 {
                return Err("Cross product requires 3D vectors".into());
            }
            let cx = a[1] * b[2] - a[2] * b[1];
            let cy = a[2] * b[0] - a[0] * b[2];
            let cz = a[0] * b[1] - a[1] * b[0];
            let ans = format!("[{}, {}, {}]", format_num(cx), format_num(cy), format_num(cz));
            return Ok(SolveResult {
                summary: format!("a × b = {}", ans),
                answer: ans.clone(),
                steps: vec![format!("a × b = {}", ans)],
            });
        } else {
            let dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
            return Ok(SolveResult {
                summary: format!("a · b = {}", format_num(dot)),
                answer: format_num(dot),
                steps: vec![format!("Σ(a_i * b_i) = {}", format_num(dot))],
            });
        }
    }
    if let Some(rest) = strip_any_prefix(&lower, raw, &["det ", "inv "]) {
        let is_inv = lower.starts_with("inv ");
        let vals = parse_number_list(rest)?;
        if vals.len() == 4 {
            let det = vals[0] * vals[3] - vals[1] * vals[2];
            if !is_inv {
                return Ok(SolveResult {
                    summary: format!("det = {}", format_num(det)),
                    answer: format_num(det),
                    steps: vec![format!("({}*{}) - ({}*{}) = {}", format_num(vals[0]), format_num(vals[3]), format_num(vals[1]), format_num(vals[2]), format_num(det))],
                });
            } else {
                if det.abs() < 1e-12 {
                    return Err("Singular matrix (det = 0)".into());
                }
                let inv = [vals[3] / det, -vals[1] / det, -vals[2] / det, vals[0] / det];
                let ans = format!("[[{}, {}], [{}, {}]]", format_num(inv[0]), format_num(inv[1]), format_num(inv[2]), format_num(inv[3]));
                return Ok(SolveResult {
                    summary: format!("A⁻¹ = {}", ans),
                    answer: ans.clone(),
                    steps: vec![format!("det(A) = {}", format_num(det)), format!("A⁻¹ = (1/det) * adj(A) = {}", ans)],
                });
            }
        } else if vals.len() == 9 && !is_inv {
            let det = vals[0] * (vals[4] * vals[8] - vals[5] * vals[7])
                - vals[1] * (vals[3] * vals[8] - vals[5] * vals[6])
                + vals[2] * (vals[3] * vals[7] - vals[4] * vals[6]);
            return Ok(SolveResult {
                summary: format!("det = {}", format_num(det)),
                answer: format_num(det),
                steps: vec![format!("3x3 determinant = {}", format_num(det))],
            });
        }
    }
    Err("Unsupported linear algebra expression".into())
}

// ---------------- Chemistry: Periodic Table, Molar Mass, Equation Balancer ----------------

fn atomic_mass(sym: &str) -> Option<f64> {
    match sym {
        "H" => Some(1.008), "He" => Some(4.0026), "Li" => Some(6.94), "Be" => Some(9.0122),
        "B" => Some(10.81), "C" => Some(12.011), "N" => Some(14.007), "O" => Some(15.999),
        "F" => Some(18.998), "Ne" => Some(20.180), "Na" => Some(22.990), "Mg" => Some(24.305),
        "Al" => Some(26.982), "Si" => Some(28.085), "P" => Some(30.974), "S" => Some(32.06),
        "Cl" => Some(35.45), "Ar" => Some(39.948), "K" => Some(39.098), "Ca" => Some(40.078),
        "Sc" => Some(44.956), "Ti" => Some(47.867), "V" => Some(50.942), "Cr" => Some(51.996),
        "Mn" => Some(54.938), "Fe" => Some(55.845), "Co" => Some(58.933), "Ni" => Some(58.693),
        "Cu" => Some(63.546), "Zn" => Some(65.38), "Ga" => Some(69.723), "Ge" => Some(72.630),
        "As" => Some(74.922), "Se" => Some(78.971), "Br" => Some(79.904), "Kr" => Some(83.798),
        "Rb" => Some(85.468), "Sr" => Some(87.62), "Y" => Some(88.906), "Zr" => Some(91.224),
        "Nb" => Some(92.906), "Mo" => Some(95.95), "Ru" => Some(101.07), "Rh" => Some(102.91),
        "Pd" => Some(106.42), "Ag" => Some(107.87), "Cd" => Some(112.41), "In" => Some(114.82),
        "Sn" => Some(118.71), "Sb" => Some(121.76), "Te" => Some(127.60), "I" => Some(126.90),
        "Xe" => Some(131.29), "Cs" => Some(132.91), "Ba" => Some(137.33), "La" => Some(138.91),
        "Ce" => Some(140.12), "Nd" => Some(144.24), "Sm" => Some(150.36), "Eu" => Some(151.96),
        "Gd" => Some(157.25), "Dy" => Some(162.50), "Er" => Some(167.26), "Yb" => Some(173.05),
        "Hf" => Some(178.49), "Ta" => Some(180.95), "W" => Some(183.84), "Re" => Some(186.21),
        "Os" => Some(190.23), "Ir" => Some(192.22), "Pt" => Some(195.08), "Au" => Some(196.97),
        "Hg" => Some(200.59), "Tl" => Some(204.38), "Pb" => Some(207.2), "Bi" => Some(208.98),
        "Po" => Some(209.0), "Rn" => Some(222.0), "Ra" => Some(226.0), "Th" => Some(232.04),
        "U" => Some(238.03), "Pu" => Some(244.0),
        _ => None,
    }
}

pub fn parse_chemical_formula(formula: &str) -> Result<BTreeMap<String, i64>, String> {
    let mut total: BTreeMap<String, i64> = BTreeMap::new();
    for segment in formula.split(&['*', '·'][..]) {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        let bytes: Vec<char> = seg.chars().collect();
        let mut idx = 0;
        let mut mult = 0i64;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            mult = mult * 10 + (bytes[idx] as i64 - '0' as i64);
            idx += 1;
        }
        let mult = if mult == 0 { 1 } else { mult };
        let parsed = parse_chem_group(&bytes, &mut idx)?;
        if idx != bytes.len() {
            return Err(format!("Unexpected character in formula '{}'", seg));
        }
        for (el, cnt) in parsed {
            *total.entry(el).or_default() += cnt * mult;
        }
    }
    if total.is_empty() {
        return Err("Empty chemical formula".into());
    }
    Ok(total)
}

fn parse_chem_group(chars: &[char], idx: &mut usize) -> Result<BTreeMap<String, i64>, String> {
    let mut map: BTreeMap<String, i64> = BTreeMap::new();
    while *idx < chars.len() {
        let c = chars[*idx];
        if c == ')' || c == ']' {
            break;
        }
        if c == '(' || c == '[' {
            let close = if c == '(' { ')' } else { ']' };
            *idx += 1;
            let inner = parse_chem_group(chars, idx)?;
            if *idx >= chars.len() || chars[*idx] != close {
                return Err("Mismatched bracket in formula".into());
            }
            *idx += 1;
            let count = parse_chem_int(chars, idx);
            for (el, cnt) in inner {
                *map.entry(el).or_default() += cnt * count;
            }
        } else if c.is_ascii_uppercase() {
            let mut sym = String::new();
            sym.push(c);
            *idx += 1;
            if *idx < chars.len() && chars[*idx].is_ascii_lowercase() {
                sym.push(chars[*idx]);
                *idx += 1;
            }
            if atomic_mass(&sym).is_none() {
                return Err(format!("Unknown element '{}'", sym));
            }
            let count = parse_chem_int(chars, idx);
            *map.entry(sym).or_default() += count;
        } else {
            return Err(format!("Unexpected token '{}' in chemical formula", c));
        }
    }
    Ok(map)
}

fn parse_chem_int(chars: &[char], idx: &mut usize) -> i64 {
    let mut n = 0i64;
    while *idx < chars.len() && chars[*idx].is_ascii_digit() {
        n = n * 10 + (chars[*idx] as i64 - '0' as i64);
        *idx += 1;
    }
    if n == 0 { 1 } else { n }
}

pub fn compute_molar_mass(formula: &str) -> Result<SolveResult, String> {
    let counts = parse_chemical_formula(formula)?;
    let mut total = 0.0;
    let mut parts = Vec::new();
    for (el, cnt) in &counts {
        let m = atomic_mass(el).ok_or_else(|| format!("Unknown element {}", el))?;
        let contrib = m * (*cnt as f64);
        total += contrib;
        parts.push((el.clone(), *cnt, contrib));
    }
    let mut steps = vec![format!("Formula: {}", formula)];
    for (el, cnt, contrib) in &parts {
        let pct = contrib / total * 100.0;
        steps.push(format!("{}: {} atom(s) -> {:.3} g/mol ({:.2}%)", el, cnt, contrib, pct));
    }
    let ans = format!("{:.3} g/mol", total);
    steps.push(format!("Total Molar Mass = {}", ans));
    Ok(SolveResult {
        summary: format!("{} -> {}", formula, ans),
        answer: ans,
        steps,
    })
}

#[derive(Clone, Copy)]
struct Rat(i128, i128);
impl Rat {
    fn new(n: i128, d: i128) -> Self {
        if d == 0 { panic!("division by zero"); }
        let mut a = n;
        let mut b = d;
        if b < 0 { a = -a; b = -b; }
        let g = gcd_i128(a.abs(), b);
        Self(a / g, b / g)
    }
    fn sub(self, o: Self) -> Self { Self::new(self.0 * o.1 - o.0 * self.1, self.1 * o.1) }
    fn mul(self, o: Self) -> Self { Self::new(self.0 * o.0, self.1 * o.1) }
    fn div(self, o: Self) -> Self { Self::new(self.0 * o.1, self.1 * o.0) }
}
fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    while b != 0 { let t = a % b; a = b; b = t; }
    a.max(1)
}
fn lcm_i128(a: i128, b: i128) -> i128 {
    (a / gcd_i128(a, b)) * b
}

pub fn balance_chemical_equation(eq: &str) -> Result<SolveResult, String> {
    let (lhs_s, rhs_s) = eq.split_once("->").or_else(|| eq.split_once('=')).ok_or("Missing '->'")?;
    let reactants: Vec<String> = lhs_s.split('+').map(|s| s.trim().trim_start_matches(|c: char| c.is_ascii_digit()).trim().to_string()).filter(|s| !s.is_empty()).collect();
    let products: Vec<String> = rhs_s.split('+').map(|s| s.trim().trim_start_matches(|c: char| c.is_ascii_digit()).trim().to_string()).filter(|s| !s.is_empty()).collect();
    if reactants.is_empty() || products.is_empty() {
        return Err("Empty reactants or products".into());
    }

    let mut species: Vec<(String, BTreeMap<String, i64>, i128)> = Vec::new();
    let mut elements: BTreeSet<String> = BTreeSet::new();
    for r in &reactants {
        let m = parse_chemical_formula(r)?;
        elements.extend(m.keys().cloned());
        species.push((r.clone(), m, 1));
    }
    for p in &products {
        let m = parse_chemical_formula(p)?;
        elements.extend(m.keys().cloned());
        species.push((p.clone(), m, -1));
    }

    let el_list: Vec<String> = elements.into_iter().collect();
    let rows = el_list.len();
    let cols = species.len();
    let mut mat = vec![vec![Rat::new(0, 1); cols]; rows];
    for (r_idx, el) in el_list.iter().enumerate() {
        for (c_idx, (_, counts, sign)) in species.iter().enumerate() {
            let cnt = *counts.get(el).unwrap_or(&0) as i128;
            mat[r_idx][c_idx] = Rat::new(cnt * (*sign), 1);
        }
    }

    // RREF over Q
    let mut piv_cols = Vec::new();
    let mut r = 0;
    for c in 0..cols {
        if r >= rows { break; }
        let Some(piv) = (r..rows).find(|&rr| mat[rr][c].0 != 0) else { continue; };
        mat.swap(r, piv);
        let scale = mat[r][c];
        for j in c..cols {
            mat[r][j] = mat[r][j].div(scale);
        }
        for rr in 0..rows {
            if rr != r && mat[rr][c].0 != 0 {
                let factor = mat[rr][c];
                for j in c..cols {
                    let sub = factor.mul(mat[r][j]);
                    mat[rr][j] = mat[rr][j].sub(sub);
                }
            }
        }
        piv_cols.push(c);
        r += 1;
    }

    let free_cols: Vec<usize> = (0..cols).filter(|c| !piv_cols.contains(c)).collect();
    if free_cols.len() != 1 {
        return Err("Reaction does not have a unique minimal integer balance".into());
    }
    let free_col = free_cols[0];
    let mut sol_rat = vec![Rat::new(0, 1); cols];
    sol_rat[free_col] = Rat::new(1, 1);
    for (row_idx, &pcol) in piv_cols.iter().enumerate() {
        sol_rat[pcol] = Rat::new(-mat[row_idx][free_col].0, mat[row_idx][free_col].1);
    }

    let mut common_den = 1i128;
    for r in &sol_rat {
        common_den = lcm_i128(common_den, r.1);
    }
    let mut coeffs: Vec<i128> = sol_rat.iter().map(|r| r.0 * (common_den / r.1)).collect();
    if coeffs[0] < 0 {
        for c in &mut coeffs { *c = -*c; }
    }
    if coeffs.iter().any(|&c| c <= 0) {
        return Err("Could not find strictly positive integer coefficients".into());
    }
    let g = coeffs.iter().fold(0i128, |acc, &c| if acc == 0 { c } else { gcd_i128(acc, c) });
    for c in &mut coeffs { *c /= g; }

    let fmt_side = |slice: &[(String, i128)]| -> String {
        slice
            .iter()
            .map(|(f, c)| if *c == 1 { f.clone() } else { format!("{} {}", c, f) })
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let n_react = reactants.len();
    let pairs: Vec<(String, i128)> = species.iter().zip(&coeffs).map(|((name, _, _), &c)| (name.clone(), c)).collect();
    let balanced = format!("{} -> {}", fmt_side(&pairs[..n_react]), fmt_side(&pairs[n_react..]));

    Ok(SolveResult {
        summary: balanced.clone(),
        answer: balanced.clone(),
        steps: vec![
            format!("Elements conserved: {}", el_list.join(", ")),
            format!("Nullspace RREF integer coefficients: {:?}", coeffs),
            format!("Balanced: {}", balanced),
        ],
    })
}

// ---------------- Units & Physical Constants ----------------

fn try_unit_conversion(raw: &str) -> Option<SolveResult> {
    let lower = raw.to_lowercase();
    let body = strip_any_prefix(&lower, raw, &["convert "]).unwrap_or(raw).trim();
    let (left, to_u) = body.split_once(" to ").or_else(|| body.split_once(" in "))?;
    let left = left.trim();
    let split_pos = left.find(|c: char| c.is_ascii_alphabetic())?;
    let val: f64 = left[..split_pos].trim().parse().ok()?;
    let from_u = left[split_pos..].trim();
    let to_u = to_u.trim();

    if let Some(res) = convert_temperature(val, from_u, to_u) {
        let fmt = format!("{} {}", format_num(res), to_u);
        return Some(SolveResult {
            summary: format!("{} {} = {}", format_num(val), from_u, fmt),
            answer: fmt.clone(),
            steps: vec![format!("Temperature conversion: {} {} -> {}", format_num(val), from_u, fmt)],
        });
    }

    let (cat1, f1) = unit_factor(from_u)?;
    let (cat2, f2) = unit_factor(to_u)?;
    if cat1 != cat2 {
        return None;
    }
    let converted = val * f1 / f2;
    let fmt = format!("{} {}", format_num(converted), to_u);
    Some(SolveResult {
        summary: format!("{} {} = {}", format_num(val), from_u, fmt),
        answer: fmt.clone(),
        steps: vec![
            format!("Dimension: {}", cat1),
            format!("{} * ({} / {}) = {}", format_num(val), f1, f2, fmt),
        ],
    })
}

fn convert_temperature(val: f64, from: &str, to: &str) -> Option<f64> {
    let f = from.to_lowercase();
    let t = to.to_lowercase();
    let c = match f.as_str() {
        "c" | "degc" | "celsius" => val,
        "f" | "degf" | "fahrenheit" => (val - 32.0) * 5.0 / 9.0,
        "k" | "kelvin" => val - 273.15,
        _ => return None,
    };
    match t.as_str() {
        "c" | "degc" | "celsius" => Some(c),
        "f" | "degf" | "fahrenheit" => Some(c * 9.0 / 5.0 + 32.0),
        "k" | "kelvin" => Some(c + 273.15),
        _ => None,
    }
}

fn unit_factor(unit: &str) -> Option<(&'static str, f64)> {
    match unit.trim() {
        // Length (base m)
        "m" => Some(("length", 1.0)),
        "km" => Some(("length", 1000.0)),
        "cm" => Some(("length", 0.01)),
        "mm" => Some(("length", 0.001)),
        "um" | "µm" => Some(("length", 1e-6)),
        "nm" => Some(("length", 1e-9)),
        "mi" | "mile" | "miles" => Some(("length", 1609.344)),
        "yd" => Some(("length", 0.9144)),
        "ft" | "feet" => Some(("length", 0.3048)),
        "in" | "inch" | "inches" => Some(("length", 0.0254)),
        "au" => Some(("length", 1.495_978_707e11)),
        "ly" => Some(("length", 9.460_730_472_580_8e15)),
        // Mass (base kg)
        "kg" => Some(("mass", 1.0)),
        "g" => Some(("mass", 1e-3)),
        "mg" => Some(("mass", 1e-6)),
        "ug" => Some(("mass", 1e-9)),
        "lb" | "lbs" => Some(("mass", 0.453_592_37)),
        "oz" => Some(("mass", 0.028_349_523_125)),
        "ton" | "t" => Some(("mass", 1000.0)),
        // Time (base s)
        "s" | "sec" | "secs" => Some(("time", 1.0)),
        "ms" => Some(("time", 1e-3)),
        "us" => Some(("time", 1e-6)),
        "ns" => Some(("time", 1e-9)),
        "min" | "mins" => Some(("time", 60.0)),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(("time", 3600.0)),
        "day" | "days" => Some(("time", 86400.0)),
        // Speed (base m/s)
        "m/s" => Some(("speed", 1.0)),
        "km/h" | "kph" => Some(("speed", 1.0 / 3.6)),
        "mph" | "mi/h" => Some(("speed", 0.44704)),
        "knots" | "kt" => Some(("speed", 0.514_444)),
        // Energy (base J)
        "J" | "j" => Some(("energy", 1.0)),
        "kJ" | "kj" => Some(("energy", 1e3)),
        "MJ" | "mj" => Some(("energy", 1e6)),
        "cal" => Some(("energy", 4.184)),
        "kcal" => Some(("energy", 4184.0)),
        "Wh" | "wh" => Some(("energy", 3600.0)),
        "kWh" | "kwh" => Some(("energy", 3.6e6)),
        "eV" | "ev" => Some(("energy", 1.602_176_634e-19)),
        "MeV" | "mev" => Some(("energy", 1.602_176_634e-13)),
        // Pressure (base Pa)
        "Pa" | "pa" => Some(("pressure", 1.0)),
        "kPa" | "kpa" => Some(("pressure", 1e3)),
        "MPa" | "mpa" => Some(("pressure", 1e6)),
        "bar" => Some(("pressure", 1e5)),
        "atm" => Some(("pressure", 101_325.0)),
        "psi" => Some(("pressure", 6894.757_293)),
        "mmHg" | "torr" => Some(("pressure", 133.322_368)),
        // Data (base bytes)
        "B" | "bytes" => Some(("data", 1.0)),
        "KB" => Some(("data", 1e3)),
        "MB" => Some(("data", 1e6)),
        "GB" => Some(("data", 1e9)),
        "TB" => Some(("data", 1e12)),
        "KiB" => Some(("data", 1024.0)),
        "MiB" => Some(("data", 1024.0 * 1024.0)),
        "GiB" => Some(("data", 1024.0 * 1024.0 * 1024.0)),
        "TiB" => Some(("data", 1024.0 * 1024.0 * 1024.0 * 1024.0)),
        // Angle (base rad)
        "rad" => Some(("angle", 1.0)),
        "deg" | "°" => Some(("angle", std::f64::consts::PI / 180.0)),
        _ => None,
    }
}

fn lookup_physical_constant(lower: &str) -> SolveResult {
    let table = [
        ("Speed of light (c)", "299,792,458 m/s"),
        ("Planck constant (h)", "6.62607015e-34 J·s"),
        ("Gravitational constant (G)", "6.67430e-11 m³·kg⁻¹·s⁻²"),
        ("Elementary charge (e)", "1.602176634e-19 C"),
        ("Boltzmann constant (k_B)", "1.380649e-23 J/K"),
        ("Avogadro constant (N_A)", "6.02214076e23 mol⁻¹"),
        ("Gas constant (R)", "8.314462618 J·mol⁻¹·K⁻¹"),
        ("Electron mass (m_e)", "9.1093837015e-31 kg"),
        ("Standard gravity (g)", "9.80665 m/s²"),
    ];
    let q = lower.trim_start_matches("physics constant").trim_start_matches("constants").trim_start_matches("constant").trim();
    let matched: Vec<String> = table
        .iter()
        .filter(|(k, _)| q.is_empty() || k.to_lowercase().contains(q))
        .map(|(k, v)| format!("{}: {}", k, v))
        .collect();
    let out = if matched.is_empty() {
        table.iter().map(|(k, v)| format!("{}: {}", k, v)).collect()
    } else {
        matched
    };
    SolveResult {
        summary: out.first().cloned().unwrap_or_default(),
        answer: out.join(" | "),
        steps: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quadratic_and_linear_solver() {
        let q = try_solve("solve x^2 - 5x + 6 = 0").unwrap();
        assert!(q.answer.contains('3') && q.answer.contains('2'));

        let s = try_solve("solve 2x + y = 5, x - y = 1").unwrap();
        assert!(s.answer.contains("x = 2") && s.answer.contains("y = 1"));
    }

    #[test]
    fn test_symbolic_diff_and_integral() {
        let d = try_solve("diff x^3 + sin(x)").unwrap();
        assert!(d.answer.contains("3x^2") && d.answer.contains("cos(x)"));

        let i = try_solve("integrate x^2 from 0 to 3").unwrap();
        assert_eq!(i.answer, "9");
    }

    #[test]
    fn test_chemistry_balance_and_molar_mass() {
        let bal = try_solve("balance Fe + O2 -> Fe2O3").unwrap();
        assert_eq!(bal.answer, "4 Fe + 3 O2 -> 2 Fe2O3");

        let mw = try_solve("molar mass H2SO4").unwrap();
        assert!(mw.answer.starts_with("98.0"));
    }

    #[test]
    fn test_unit_conversion() {
        let u = try_solve("convert 108 km/h to m/s").unwrap();
        assert_eq!(u.answer, "30 m/s");
    }
}
