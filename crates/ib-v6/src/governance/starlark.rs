//! A deliberately restricted, deterministic Starlark expression/statement evaluator.
//! Unsupported syntax is rejected rather than guessed. There is no host I/O.
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const FUEL: usize = 10_000;
const MAX_COLLECTION: usize = 256;
const MAX_VALUE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug)]
enum Expr {
    Literal(Value),
    Name(String),
    Attr(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Unary(Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    List(Vec<Expr>),
    Dict(Vec<(String, Expr)>),
}
#[derive(Clone, Debug)]
enum Stmt {
    Return(Expr),
    Assign(String, Expr),
    If(Vec<(Expr, Vec<Stmt>)>, Vec<Stmt>),
    For(String, Expr, Vec<Stmt>),
}
#[derive(Clone, Debug)]
struct Function {
    params: Vec<String>,
    body: Vec<Stmt>,
}
#[derive(Clone, Debug)]
pub struct Program {
    functions: BTreeMap<String, Function>,
}
#[derive(Clone, Debug)]
struct Token {
    text: String,
    string: bool,
}

fn tokens(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = vec![];
    let mut p = 0;
    while p < chars.len() {
        let c = chars[p];
        if c.is_whitespace() {
            p += 1;
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            p += 1;
            let mut text = String::new();
            let mut closed = false;
            while p < chars.len() {
                let c = chars[p];
                p += 1;
                if c == quote {
                    closed = true;
                    break;
                }
                if c == '\\' {
                    if p == chars.len() {
                        return Err("unterminated escape".into());
                    }
                    let escaped = chars[p];
                    p += 1;
                    text.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        '\\' => '\\',
                        '\'' => '\'',
                        '"' => '"',
                        _ => return Err("unsupported string escape".into()),
                    });
                } else {
                    text.push(c);
                }
            }
            if !closed {
                return Err("unterminated string".into());
            }
            out.push(Token { text, string: true });
            continue;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            let start = p;
            p += 1;
            while p < chars.len() && (chars[p].is_ascii_alphanumeric() || chars[p] == '_') {
                p += 1;
            }
            out.push(Token {
                text: chars[start..p].iter().collect(),
                string: false,
            });
            continue;
        }
        let mut text = c.to_string();
        p += 1;
        if p < chars.len()
            && matches!(
                (c, chars[p]),
                ('=', '=') | ('!', '=') | ('<', '=') | ('>', '=')
            )
        {
            text.push(chars[p]);
            p += 1;
        }
        if ![
            "(", ")", "[", "]", "{", "}", ",", ":", ".", "==", "!=", "<", ">", "<=", ">=", "+", "-",
        ]
        .contains(&text.as_str())
        {
            return Err(format!("unsupported token {text}"));
        }
        out.push(Token {
            text,
            string: false,
        });
    }
    Ok(out)
}
/// The deepest expression tree the parser builds. Chains of operators, attributes and
/// indexes deepen the tree without parser recursion, and compile checks, clones and drops
/// all recurse over it.
const MAX_EXPR_TREE_DEPTH: usize = 256;
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    /// Tree depth of the sub-expressions parsed so far in the current frame.
    tree: usize,
}
impl Parser {
    fn peek(&self) -> &str {
        self.tokens
            .get(self.pos)
            .map(|t| t.text.as_str())
            .unwrap_or("")
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek() == s && !self.tokens[self.pos].string {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn need(&mut self, s: &str) -> Result<(), String> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected {s}"))
        }
    }
    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        if self.depth >= 64 {
            return Err("expression nesting limit exceeded".into());
        }
        self.depth += 1;
        let outer = std::mem::take(&mut self.tree);
        let result = self.expr_inner(min);
        self.depth -= 1;
        self.tree = self.tree.max(outer);
        result
    }
    /// Record one more tree level over the current left operand and the operands in `self.tree`.
    fn grow(&mut self, left: usize) -> Result<(), String> {
        self.tree = self.tree.max(left) + 1;
        if self.tree > MAX_EXPR_TREE_DEPTH {
            return Err("expression nesting limit exceeded".into());
        }
        Ok(())
    }
    fn expr_inner(&mut self, min: u8) -> Result<Expr, String> {
        let t = self
            .tokens
            .get(self.pos)
            .ok_or("expected expression")?
            .clone();
        self.pos += 1;
        let mut left = if t.string {
            Expr::Literal(Value::String(t.text))
        } else {
            match t.text.as_str() {
                "True" => Expr::Literal(json!(true)),
                "False" => Expr::Literal(json!(false)),
                "None" => Expr::Literal(Value::Null),
                "not" => Expr::Unary(Box::new(self.expr(4)?)),
                "(" => {
                    let e = self.expr(0)?;
                    self.need(")")?;
                    e
                }
                "[" => {
                    let mut es = vec![];
                    if !self.eat("]") {
                        loop {
                            es.push(self.expr(0)?);
                            if self.eat("]") {
                                break;
                            }
                            self.need(",")?;
                            if self.eat("]") {
                                break;
                            }
                        }
                    }
                    Expr::List(es)
                }
                "{" => {
                    let mut es = vec![];
                    if !self.eat("}") {
                        loop {
                            let k = self
                                .tokens
                                .get(self.pos)
                                .ok_or("expected record key")?
                                .clone();
                            self.pos += 1;
                            if !k.string {
                                return Err("record keys must be strings".into());
                            }
                            self.need(":")?;
                            es.push((k.text, self.expr(0)?));
                            if self.eat("}") {
                                break;
                            }
                            self.need(",")?;
                            if self.eat("}") {
                                break;
                            }
                        }
                    }
                    Expr::Dict(es)
                }
                _ if t.text.chars().all(|c| c.is_ascii_digit()) => Expr::Literal(json!(
                    t.text.parse::<i64>().map_err(|_| "integer overflow")?
                )),
                _ if identifier(&t.text) => Expr::Name(t.text),
                _ => return Err("unsupported expression".into()),
            }
        };
        self.grow(0)?;
        loop {
            if self.eat(".") {
                let name = self
                    .tokens
                    .get(self.pos)
                    .ok_or("expected attribute")?
                    .text
                    .clone();
                self.pos += 1;
                if !identifier(&name) {
                    return Err("invalid attribute".into());
                }
                left = Expr::Attr(Box::new(left), name);
                self.grow(0)?;
                continue;
            }
            if self.eat("[") {
                let left_depth = std::mem::take(&mut self.tree);
                let key = self.expr(0)?;
                self.need("]")?;
                left = Expr::Index(Box::new(left), Box::new(key));
                self.grow(left_depth)?;
                continue;
            }
            if self.eat("(") {
                let Expr::Name(name) = left else {
                    return Err("only named pure functions may be called".into());
                };
                let left_depth = std::mem::take(&mut self.tree);
                let mut args = vec![];
                if !self.eat(")") {
                    loop {
                        args.push(self.expr(0)?);
                        if self.eat(")") {
                            break;
                        }
                        self.need(",")?;
                        if self.eat(")") {
                            break;
                        }
                    }
                }
                left = Expr::Call(name, args);
                self.grow(left_depth)?;
                continue;
            }
            let op = self.peek();
            let power = match op {
                "or" => 1,
                "and" => 2,
                "==" | "!=" | "<" | ">" | "<=" | ">=" | "in" | "not" => 3,
                "+" | "-" => 4,
                _ => break,
            };
            if power < min {
                break;
            }
            let mut op = op.to_string();
            self.pos += 1;
            if op == "not" {
                self.need("in")?;
                op = "not in".into();
            }
            let left_depth = std::mem::take(&mut self.tree);
            let right = self.expr(power + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
            self.grow(left_depth)?;
        }
        Ok(left)
    }
}
fn expression(s: &str) -> Result<Expr, String> {
    let mut p = Parser {
        tokens: tokens(s)?,
        pos: 0,
        depth: 0,
        tree: 0,
    };
    let e = p.expr(0)?;
    if p.pos != p.tokens.len() {
        return Err("trailing unsupported expression syntax".into());
    }
    Ok(e)
}
fn identifier(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
impl Program {
    pub fn compile(source: &str) -> Result<Self, String> {
        if source.len() > 65_536 {
            return Err("module exceeds 65536 bytes".into());
        }
        let mut lines = vec![];
        for (i, line) in source.lines().enumerate() {
            if line.contains('\t') {
                return Err(format!("line {}: tabs are unsupported", i + 1));
            }
            let text = line.trim();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            lines.push((
                line.len() - line.trim_start().len(),
                text.to_string(),
                i + 1,
            ));
        }
        let mut p = 0;
        let mut functions = BTreeMap::new();
        while p < lines.len() {
            let (indent, line, number) = &lines[p];
            if *indent != 0 || !line.starts_with("def ") || !line.ends_with(":") {
                return Err(format!("line {number}: expected function definition"));
            }
            let signature = &line[4..line.len() - 1];
            let (name, tail) = signature
                .split_once('(')
                .ok_or("invalid function signature")?;
            if !identifier(name) || !tail.ends_with(')') {
                return Err("invalid function signature".into());
            }
            let params: Vec<String> = tail[..tail.len() - 1]
                .split(',')
                .filter(|p| !p.trim().is_empty())
                .map(|p| p.trim().into())
                .collect();
            if params.len() > 16
                || params.iter().any(|p| !identifier(p))
                || params
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    != params.len()
            {
                return Err("invalid function parameter".into());
            }
            let name = name.to_string();
            p += 1;
            let body = block(&lines, &mut p, 0)?;
            if body.is_empty() || functions.insert(name, Function { params, body }).is_some() {
                return Err("empty or duplicate function".into());
            }
        }
        if functions.is_empty() {
            return Err("module has no functions".into());
        }
        for function in functions.values() {
            check_calls(&function.body, &functions)?;
        }
        Ok(Self { functions })
    }
    pub fn evaluate(
        &self,
        entry: &str,
        call: &Value,
        context: &Value,
        hook: &mut dyn FnMut(&Value, &Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let mut runtime = Runtime {
            program: self,
            fuel: FUEL,
            depth: 0,
            hook,
        };
        runtime.call(entry, vec![call.clone(), context.clone()])
    }
    pub fn has_entry(&self, name: &str, arity: usize) -> bool {
        self.functions
            .get(name)
            .is_some_and(|f| f.params.len() == arity)
    }
}
fn check_calls(statements: &[Stmt], functions: &BTreeMap<String, Function>) -> Result<(), String> {
    fn check_expr(e: &Expr, functions: &BTreeMap<String, Function>) -> Result<(), String> {
        match e {
            Expr::Call(name, args) => {
                let arity = match name.as_str() {
                    "allow" => Some(0..=0),
                    "deny" | "require_approval" | "fail" => Some(0..=1),
                    "dispatch" | "len" => Some(1..=1),
                    "invoke_hook" => Some(2..=2),
                    _ => None,
                };
                if let Some(arity) = arity {
                    if !arity.contains(&args.len()) {
                        return Err(format!("{name}: wrong argument count"));
                    }
                } else if let Some(function) = functions.get(name) {
                    if function.params.len() != args.len() {
                        return Err(format!("{name}: wrong argument count"));
                    }
                } else {
                    return Err(format!("unknown or unsupported pure function {name}"));
                }
                for arg in args {
                    check_expr(arg, functions)?;
                }
            }
            Expr::Attr(e, _) | Expr::Unary(e) => check_expr(e, functions)?,
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                check_expr(a, functions)?;
                check_expr(b, functions)?;
            }
            Expr::List(es) => {
                for e in es {
                    check_expr(e, functions)?;
                }
            }
            Expr::Dict(es) => {
                for (_, e) in es {
                    check_expr(e, functions)?;
                }
            }
            Expr::Literal(_) | Expr::Name(_) => {}
        }
        Ok(())
    }
    for statement in statements {
        match statement {
            Stmt::Return(e) | Stmt::Assign(_, e) => check_expr(e, functions)?,
            Stmt::If(branches, other) => {
                for (condition, body) in branches {
                    check_expr(condition, functions)?;
                    check_calls(body, functions)?;
                }
                check_calls(other, functions)?;
            }
            Stmt::For(_, e, body) => {
                check_expr(e, functions)?;
                check_calls(body, functions)?;
            }
        }
    }
    Ok(())
}
fn block(
    lines: &[(usize, String, usize)],
    p: &mut usize,
    parent: usize,
) -> Result<Vec<Stmt>, String> {
    if *p == lines.len() || lines[*p].0 <= parent {
        return Err("missing indented body".into());
    }
    let indent = lines[*p].0;
    let mut out = vec![];
    while *p < lines.len() && lines[*p].0 > parent {
        let (n, line, num) = lines[*p].clone();
        if n != indent {
            return Err(format!("line {num}: unexpected indentation"));
        }
        if line.starts_with("elif ") || line == "else:" {
            break;
        }
        *p += 1;
        let stmt = if let Some(rest) = line.strip_prefix("return ") {
            Stmt::Return(expression(rest)?)
        } else if line.starts_with("if ") && line.ends_with(':') {
            let mut branches = vec![(
                expression(&line[3..line.len() - 1])?,
                block(lines, p, indent)?,
            )];
            let mut other = vec![];
            while *p < lines.len() && lines[*p].0 == indent {
                let clause = lines[*p].1.clone();
                if clause.starts_with("elif ") && clause.ends_with(':') {
                    *p += 1;
                    branches.push((
                        expression(&clause[5..clause.len() - 1])?,
                        block(lines, p, indent)?,
                    ));
                } else if clause == "else:" {
                    *p += 1;
                    other = block(lines, p, indent)?;
                    break;
                } else {
                    break;
                }
            }
            Stmt::If(branches, other)
        } else if line.starts_with("for ") && line.ends_with(':') {
            let (name, expr) = line[4..line.len() - 1]
                .split_once(" in ")
                .ok_or("invalid for statement")?;
            if !identifier(name) {
                return Err("invalid loop variable".into());
            }
            Stmt::For(name.into(), expression(expr)?, block(lines, p, indent)?)
        } else if let Some((name, expr)) = line.split_once(" = ") {
            if !identifier(name) {
                return Err("only local variable assignment is supported".into());
            }
            Stmt::Assign(name.into(), expression(expr)?)
        } else {
            return Err(format!("line {num}: unsupported statement"));
        };
        out.push(stmt);
    }
    Ok(out)
}
struct Runtime<'a> {
    program: &'a Program,
    fuel: usize,
    depth: usize,
    hook: &'a mut dyn FnMut(&Value, &Value) -> Result<Value, String>,
}
impl Runtime<'_> {
    fn spend(&mut self) -> Result<(), String> {
        self.fuel = self
            .fuel
            .checked_sub(1)
            .ok_or("instruction limit exceeded")?;
        Ok(())
    }
    fn call(&mut self, name: &str, args: Vec<Value>) -> Result<Value, String> {
        self.spend()?;
        bound_values(args.iter())?;
        match name {
            "allow" if args.is_empty() => return Ok(json!({"decision":"allow"})),
            "deny" | "require_approval" if args.len() <= 1 => {
                return Ok(
                    json!({"decision":name,"reason":args.first().cloned().unwrap_or(json!(name))}),
                );
            }
            "dispatch" if args.len() == 1 => {
                return Ok(json!({"decision":"allow","dispatch_call":args[0]}));
            }
            "invoke_hook" if args.len() == 2 => return (self.hook)(&args[0], &args[1]),
            "len" if args.len() == 1 => {
                return Ok(json!(match &args[0] {
                    Value::Array(a) => a.len(),
                    Value::Object(o) => o.len(),
                    Value::String(s) => s.chars().count(),
                    _ => return Err("len requires collection".into()),
                }));
            }
            "fail" => return Err("candidate exception".into()),
            _ => {}
        }
        let f = self
            .program
            .functions
            .get(name)
            .ok_or_else(|| format!("unknown or unsupported pure function {name}"))?
            .clone();
        if f.params.len() != args.len() {
            return Err("wrong argument count".into());
        }
        if self.depth >= 32 {
            return Err("call depth exceeded".into());
        }
        self.depth += 1;
        let mut env: BTreeMap<String, Value> = f.params.into_iter().zip(args).collect();
        let result = self.run(&f.body, &mut env);
        self.depth -= 1;
        result?.ok_or_else(|| "function did not return a decision".into())
    }
    fn run(
        &mut self,
        statements: &[Stmt],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Option<Value>, String> {
        for stmt in statements {
            self.spend()?;
            match stmt {
                Stmt::Return(e) => return Ok(Some(self.eval(e, env)?)),
                Stmt::Assign(k, e) => {
                    let v = self.eval(e, env)?;
                    env.insert(k.clone(), v);
                    bound_values(env.values())?;
                }
                Stmt::If(branches, other) => {
                    let mut selected = other;
                    for (condition, body) in branches {
                        if truth(&self.eval(condition, env)?) {
                            selected = body;
                            break;
                        }
                    }
                    if let Some(v) = self.run(selected, env)? {
                        return Ok(Some(v));
                    }
                }
                Stmt::For(name, e, body) => {
                    let value = self.eval(e, env)?;
                    let values: Vec<Value> = match value {
                        Value::Array(v) => v,
                        Value::Object(v) => v.keys().map(|k| json!(k)).collect(),
                        _ => return Err("for requires bounded collection".into()),
                    };
                    if values.len() > MAX_COLLECTION {
                        return Err("collection bound exceeded".into());
                    }
                    for v in values {
                        env.insert(name.clone(), v);
                        bound_values(env.values())?;
                        if let Some(v) = self.run(body, env)? {
                            return Ok(Some(v));
                        }
                    }
                }
            }
        }
        Ok(None)
    }
    fn eval(&mut self, e: &Expr, env: &BTreeMap<String, Value>) -> Result<Value, String> {
        self.spend()?;
        let value = match e {
            Expr::Literal(v) => v.clone(),
            Expr::Name(k) => env
                .get(k)
                .ok_or_else(|| format!("unknown name {k}"))?
                .clone(),
            Expr::Attr(base, k) => self
                .eval(base, env)?
                .get(k)
                .ok_or_else(|| format!("missing record field {k}"))?
                .clone(),
            Expr::Index(base, key) => {
                let b = self.eval(base, env)?;
                let k = self.eval(key, env)?;
                match k {
                    Value::String(k) => b.get(&k),
                    Value::Number(n) => n.as_u64().and_then(|n| b.get(n as usize)),
                    _ => None,
                }
                .ok_or("invalid collection index")?
                .clone()
            }
            Expr::Call(name, args) => {
                let args = args
                    .iter()
                    .map(|e| self.eval(e, env))
                    .collect::<Result<Vec<_>, _>>()?;
                self.call(name, args)?
            }
            Expr::Unary(e) => json!(!truth(&self.eval(e, env)?)),
            Expr::Binary(op, a, b) => {
                let a = self.eval(a, env)?;
                if op == "and" && !truth(&a) {
                    return Ok(a);
                }
                if op == "or" && truth(&a) {
                    return Ok(a);
                }
                let b = self.eval(b, env)?;
                match op.as_str() {
                    "and" | "or" => b,
                    "==" => json!(a == b),
                    "!=" => json!(a != b),
                    "in" | "not in" => {
                        let contains = match &b {
                            Value::Array(v) => v.contains(&a),
                            Value::Object(v) => a.as_str().is_some_and(|s| v.contains_key(s)),
                            Value::String(v) => a.as_str().is_some_and(|s| v.contains(s)),
                            _ => return Err("membership requires collection".into()),
                        };
                        json!(if op == "in" { contains } else { !contains })
                    }
                    "+" | "-" => {
                        let a = a.as_i64().ok_or("integer required")?;
                        let b = b.as_i64().ok_or("integer required")?;
                        json!(
                            if op == "+" {
                                a.checked_add(b)
                            } else {
                                a.checked_sub(b)
                            }
                            .ok_or("integer overflow")?
                        )
                    }
                    _ => {
                        let order = if let (Some(a), Some(b)) = (a.as_i64(), b.as_i64()) {
                            a.cmp(&b)
                        } else if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
                            a.cmp(b)
                        } else {
                            return Err(
                                "comparison requires matching integer or string types".into()
                            );
                        };
                        json!(match op.as_str() {
                            "<" => order.is_lt(),
                            ">" => order.is_gt(),
                            "<=" => !order.is_gt(),
                            ">=" => !order.is_lt(),
                            _ => return Err("unknown operator".into()),
                        })
                    }
                }
            }
            Expr::List(es) => {
                if es.len() > MAX_COLLECTION {
                    return Err("collection bound exceeded".into());
                }
                let mut values = vec![];
                for e in es {
                    values.push(self.eval(e, env)?);
                    bound_values(values.iter())?;
                }
                Value::Array(values)
            }
            Expr::Dict(es) => {
                if es.len() > MAX_COLLECTION {
                    return Err("collection bound exceeded".into());
                }
                let mut map = Map::new();
                for (k, e) in es {
                    if map.insert(k.clone(), self.eval(e, env)?).is_some() {
                        return Err("duplicate record key".into());
                    }
                    bound_values(map.values())?;
                }
                Value::Object(map)
            }
        };
        value_size(&value, 0)?;
        Ok(value)
    }
}
fn value_size(value: &Value, depth: usize) -> Result<usize, String> {
    if depth > 64 {
        return Err("memory nesting limit exceeded".into());
    }
    let size = match value {
        Value::String(s) => s.len().saturating_add(24),
        Value::Array(a) => {
            let mut n = 24usize;
            for v in a {
                n = n.saturating_add(value_size(v, depth + 1)?);
                if n > MAX_VALUE_BYTES {
                    return Err("memory limit exceeded".into());
                }
            }
            n
        }
        Value::Object(o) => {
            let mut n = 24usize;
            for (k, v) in o {
                n = n
                    .saturating_add(k.len())
                    .saturating_add(value_size(v, depth + 1)?);
                if n > MAX_VALUE_BYTES {
                    return Err("memory limit exceeded".into());
                }
            }
            n
        }
        _ => 24,
    };
    if size > MAX_VALUE_BYTES {
        Err("memory limit exceeded".into())
    } else {
        Ok(size)
    }
}
fn bound_values<'a>(values: impl Iterator<Item = &'a Value>) -> Result<(), String> {
    let mut total = 0usize;
    for value in values {
        total = total.saturating_add(value_size(value, 0)?);
        if total > MAX_VALUE_BYTES {
            return Err("memory limit exceeded".into());
        }
    }
    Ok(())
}
fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64() != Some(0),
        Value::String(s) => !s.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_executes_source() {
        let p=Program::compile("def authorize(call, context):\n    for operation in context.operations:\n        if call.operation == operation and context.active:\n            return allow()\n    return deny(\"no grant\")\n").unwrap();
        let v = p
            .evaluate(
                "authorize",
                &json!({"operation":"read"}),
                &json!({"operations":["read"],"active":true}),
                &mut |_, _| Err("no hook".into()),
            )
            .unwrap();
        assert_eq!(v["decision"], "allow");
    }
    #[test]
    fn rejects_host_and_unsupported_syntax() {
        assert!(Program::compile("load(\"network\", \"send\")").is_err());
        assert!(
            Program::compile("def authorize(call, context):\n    return open(\"secret\")").is_err()
        );
    }
    #[test]
    fn recursion_is_bounded() {
        let p =
            Program::compile("def authorize(call, context):\n    return authorize(call, context)")
                .unwrap();
        assert!(
            p.evaluate(
                "authorize",
                &Value::Null,
                &Value::Null,
                &mut |_, _| unreachable!()
            )
            .unwrap_err()
            .contains("depth")
        );
    }
    /// Operator, attribute and index chains deepen the tree without parser recursion, so the
    /// nesting guard alone does not bound it; compile, clone and drop all recurse over it.
    #[test]
    fn chained_expressions_cannot_build_an_unbounded_tree() {
        for body in [
            format!("{}1", "1+".repeat(30_000)),
            format!("call{}", ".a".repeat(30_000)),
            format!("call{}", "[0]".repeat(20_000)),
            format!("{}True", "True and ".repeat(7_000)),
        ] {
            let module = format!("def authorize(call, context):\n    return {body}\n");
            assert!(module.len() <= 65_536);
            assert!(Program::compile(&module).unwrap_err().contains("nesting"));
        }
        let chain = format!(
            "def authorize(call, context):\n    return {}1\n",
            "1+".repeat(100)
        );
        let program = Program::compile(&chain).unwrap();
        assert_eq!(
            program
                .evaluate(
                    "authorize",
                    &Value::Null,
                    &Value::Null,
                    &mut |_, _| unreachable!()
                )
                .unwrap(),
            json!(101)
        );
    }
    #[test]
    fn nesting_and_memory_growth_are_bounded() {
        let nested = format!(
            "def authorize(call, context):\n    return {}True{}\n",
            "(".repeat(100),
            ")".repeat(100)
        );
        assert!(Program::compile(&nested).unwrap_err().contains("nesting"));
        let p=Program::compile("def authorize(call, context):\n    values = [0]\n    for item in [0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19]:\n        values = [values, values]\n    return allow()\n").unwrap();
        assert!(
            p.evaluate(
                "authorize",
                &Value::Null,
                &Value::Null,
                &mut |_, _| unreachable!()
            )
            .unwrap_err()
            .contains("memory")
        );
    }
}
