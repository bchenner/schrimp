//! The CPU version of a kernel: the tree of `kernel_ir.rs` as Rust.
//!
//! A plain kernel is a loop over its grid. One with shared memory or `sync_block` runs a workgroup at a time:
//! its body is cut at every barrier, and each piece runs for all invocations of the group before the next one
//! starts. What an invocation remembers from one piece to another is kept in a `Vec` with a place for each.

use crate::ast::{BinOp, FnSig};
use crate::kernel_ir::{BufKind, Grid, KExpr, KFn, KTy, Kernels, Kind, Num, Place, S, Var, any_stmt, has_barrier};

struct Cpu<'a> {
    k: &'a Kernels,
    f: &'a KFn,
    out: String,
    indent: usize,
    /// Per local: it lives in a `Vec`, at the number of the invocation.
    kept: Vec<bool>,
    /// An invocation that has returned must be passed over in the pieces that follow.
    done: bool,
    /// Loops around the statement, in the piece it is in.
    loops: usize,
}

/// The body of the kernel. The parameters have their own names around it.
pub fn kernel_body(k: &Kernels, f: &KFn, sig: &FnSig, indent: usize) -> String {
    let mut c = Cpu { k, f, out: String::new(), indent, kept: vec![false; f.locals.len()], done: false, loops: 0 };
    c.parameters(sig);
    let grid = match f.grid {
        Grid::Size(w, h) => (f.locals[w].name.clone(), f.locals[h].name.clone()),
        Grid::Elements(b) => (format!("({}.len() as u32)", f.bufs[b].name), "1u32".to_string()),
        Grid::One => ("1u32".to_string(), "1u32".to_string()),
    };
    if f.in_groups { c.groups(&grid) } else { c.each(&grid) }
    c.out
}

/// The `@gpu_helper` as kernels call it: with their arithmetic, which wraps around.
pub fn helper(k: &Kernels, f: &KFn, sig: &FnSig, params: &str, tests: &[String]) -> String {
    let mut c = Cpu { k, f, out: String::new(), indent: 1, kept: vec![false; f.locals.len()], done: false, loops: 0 };
    let ret = f.ret.as_ref().map_or(String::new(), |t| format!(" -> {}", c.ty(t)));
    for t in tests {
        c.line(t);
    }
    c.parameters(sig);
    c.stmts(&f.body);
    format!("fn __smp_gpu_{}({}){} {{\n{}}}\n", f.name, params, ret, c.out)
}

/// Pieces without a barrier, and the statements between them that have one inside.
enum Piece<'s> {
    Run(&'s [S]),
    Around(&'s S),
}

fn pieces(body: &[S]) -> Vec<Piece<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    for (i, s) in body.iter().enumerate() {
        if has_barrier(std::slice::from_ref(s)) {
            if from < i {
                found.push(Piece::Run(&body[from..i]));
            }
            found.push(Piece::Around(s));
            from = i + 1;
        }
    }
    if from < body.len() {
        found.push(Piece::Run(&body[from..]));
    }
    found
}

/// Finds the locals that more than one piece uses.
struct Homes {
    home: Vec<Option<usize>>,
    kept: Vec<bool>,
    /// The counters of loops around pieces: all invocations have the same.
    common: Vec<bool>,
    piece: usize,
}

impl Homes {
    fn group(&mut self, body: &[S]) {
        for p in pieces(body) {
            self.piece += 1;
            match p {
                Piece::Run(ss) => ss.iter().for_each(|s| self.stmt(s)),
                Piece::Around(S::If(c, a, b)) => {
                    self.expr(c);
                    self.group(a);
                    self.group(b);
                }
                Piece::Around(S::For { var, start, end, body, .. }) => {
                    self.common[*var] = true;
                    self.expr(start);
                    self.expr(end);
                    self.group(body);
                }
                Piece::Around(S::While { before, cond, body }) => {
                    self.group(before);
                    self.piece += 1;
                    self.expr(cond);
                    self.group(body);
                }
                Piece::Around(S::Let(l, KExpr { kind: Kind::Plane(_, args, _), .. })) => {
                    args.iter().for_each(|a| self.expr(a));
                    self.kept[*l] = true;
                }
                Piece::Around(_) => {}
            }
        }
    }

    fn local(&mut self, l: usize) {
        match self.home[l] {
            None => self.home[l] = Some(self.piece),
            Some(p) if p != self.piece => self.kept[l] = true,
            _ => {}
        }
    }

    fn expr(&mut self, e: &KExpr) {
        if let Kind::Local(l) = e.kind {
            self.local(l);
        }
        e.children().into_iter().for_each(|x| self.expr(x));
    }

    fn stmt(&mut self, s: &S) {
        match s {
            S::Let(l, e) => {
                self.local(*l);
                self.expr(e);
            }
            S::Later(l) => self.local(*l),
            S::Set(place, e) => {
                match place {
                    Place::Local(l, _) => self.local(*l),
                    Place::Elem(_, i, _) => self.expr(i),
                    Place::Tile(_, y, x) => [y, x].into_iter().for_each(|i| self.expr(i)),
                }
                self.expr(e);
            }
            S::If(c, a, b) => {
                self.expr(c);
                a.iter().chain(b).for_each(|s| self.stmt(s));
            }
            S::For { var, start, end, body, .. } => {
                self.local(*var);
                self.expr(start);
                self.expr(end);
                body.iter().for_each(|s| self.stmt(s));
            }
            S::While { before, cond, body } => {
                self.expr(cond);
                before.iter().chain(body).for_each(|s| self.stmt(s));
            }
            S::Do(e) | S::Return(Some(e)) => self.expr(e),
            S::Return(None) | S::Break | S::Continue | S::Barrier(_) => {}
        }
    }
}

/// A `break` or `continue` of a loop around the statements.
fn leaves_loop(body: &[S]) -> bool {
    body.iter().any(|s| match s {
        S::Break | S::Continue => true,
        S::If(_, a, b) => leaves_loop(a) || leaves_loop(b),
        _ => false,
    })
}

impl Cpu<'_> {
    fn line(&mut self, s: &str) {
        self.out.push_str(&"    ".repeat(self.indent));
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn open(&mut self, s: &str) {
        self.line(s);
        self.indent += 1;
    }

    fn close(&mut self) {
        self.indent -= 1;
        self.line("}");
    }

    /// The parameters under the names and with the types the tree has for them.
    fn parameters(&mut self, sig: &FnSig) {
        for s in &self.f.scalars {
            let (from, to) = (&sig.params[s.param].name, &self.f.locals[s.local].name);
            if s.wide {
                self.line(&format!("let {}: u32 = u32::try_from({}).expect(\"a `usize` is a `u32` in GPU code\");", to, from));
            } else if from != to {
                self.line(&format!("let {} = {};", to, from));
            }
        }
        for b in &self.f.bufs {
            let writes = match &b.kind {
                BufKind::Slice { writes, .. } | BufKind::Handle { writes, .. } => *writes,
                BufKind::Shared { .. } | BufKind::Tile { .. } => continue,
            };
            if b.name != b.source {
                self.line(&format!("let {} = {}{};", b.name, if writes { "&mut *" } else { "" }, b.source));
            }
        }
    }

    fn each(&mut self, (w, h): &(String, String)) {
        let (wx, wy) = self.f.size;
        self.open(&format!("for gid_y in 0..{} {{", h));
        self.open(&format!("for gid_x in 0..{} {{", w));
        self.line(&format!("let (lid_x, lid_y): (u32, u32) = (gid_x % {}, gid_y % {});", wx.max(1), wy.unwrap_or(1).max(1)));
        self.line(&format!("let tid: u32 = {};", self.tid()));
        self.open("'__inv: {");
        self.stmts(&self.f.body);
        self.close();
        self.close();
        self.close();
    }

    fn tid(&self) -> String {
        match self.f.grid {
            Grid::Size(w, _) => {
                let at = format!("gid_y.wrapping_mul({}).wrapping_add(gid_x)", self.f.locals[w].name);
                if self.f.in_groups { format!("if __in {{ {} }} else {{ u32::MAX }}", at) } else { at }
            }
            _ => "gid_x".to_string(),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Workgroups

    fn invocations(&self) -> usize {
        self.f.size.0.max(1) as usize * self.f.size.1.unwrap_or(1).max(1) as usize
    }

    fn groups(&mut self, (w, h): &(String, String)) {
        let f = self.f;
        let n = self.invocations();
        let mut homes = Homes { home: vec![None; f.locals.len()], kept: self.kept.clone(), common: self.kept.clone(), piece: 0 };
        homes.group(&f.body);
        for (l, local) in f.locals.iter().enumerate() {
            if homes.kept[l] && !homes.common[l] && f.scalars.iter().all(|s| s.local != l) {
                self.kept[l] = true;
                self.line(&format!("let {}: &mut [{}] = &mut vec![{}; {}][..];", local.name, self.ty(&local.ty), self.zero(&local.ty), n));
            }
        }
        let mut clean = Vec::new();
        for b in &f.bufs {
            let (elem, len) = match &b.kind {
                BufKind::Shared { elem, len } => (elem, *len as usize),
                BufKind::Tile { elem, h, w } => (elem, *h as usize * *w as usize),
                _ => continue,
            };
            self.line(&format!("let {}: &mut [{}] = &mut vec![{}; {}][..];", b.name, self.ty(elem), self.zero(elem), len));
            clean.push(format!("{}.fill({});", b.name, self.zero(elem)));
        }
        self.done = has_barrier(&f.body) && any_stmt(&f.body, &|s| matches!(s, S::Return(_)));
        if self.done {
            self.line(&format!("let __done: &mut [bool] = &mut vec![false; {}][..];", n));
            clean.push("__done.fill(false);".to_string());
        }
        self.line(&format!("let (__w, __h): (u32, u32) = ({}, {});", w, h));
        self.open(&format!("for __gy in 0..__h.div_ceil({}) {{", f.size.1.unwrap_or(1).max(1)));
        self.open(&format!("for __gx in 0..__w.div_ceil({}) {{", f.size.0.max(1)));
        self.open("'__group: {");
        for c in clean {
            self.line(&c);
        }
        self.group(&f.body);
        self.close();
        self.close();
        self.close();
    }

    /// The variables of invocation `__l`.
    fn invocation(&self) -> String {
        let (wx, wy) = (self.f.size.0.max(1), self.f.size.1.unwrap_or(1).max(1));
        format!(
            "let (lid_x, lid_y): (u32, u32) = (__l as u32 % {wx}, __l as u32 / {wx}); let (gid_x, gid_y): (u32, u32) = (__gx * {wx} + lid_x, __gy * {wy} + lid_y); \
             let __in = gid_x < __w && gid_y < __h; let tid: u32 = {};",
            self.tid()
        )
    }

    /// A value that all invocations agree on. The first one is always inside the grid.
    fn common(&self, e: &KExpr) -> String {
        format!("({{ let __l = 0usize; {} {} }})", self.invocation(), self.e(e))
    }

    fn group(&mut self, body: &[S]) {
        for p in pieces(body) {
            match p {
                Piece::Run(ss) => self.run(ss),
                Piece::Around(S::If(c, a, b)) => {
                    self.open(&format!("if {} {{", self.common(c)));
                    self.group(a);
                    self.indent -= 1;
                    self.open("} else {");
                    self.group(b);
                    self.close();
                }
                Piece::Around(S::For { var, start, end, inclusive, body }) => {
                    let dots = if *inclusive { "..=" } else { ".." };
                    self.open(&format!("for {} in {}{}{} {{", self.f.locals[*var].name, self.common(start), dots, self.common(end)));
                    self.group(body);
                    self.close();
                }
                Piece::Around(S::While { before, cond, body }) => {
                    self.open("loop {");
                    self.group(before);
                    self.line(&format!("if !{} {{ break; }}", self.common(cond)));
                    self.group(body);
                    self.close();
                }
                Piece::Around(S::Let(l, KExpr { kind: Kind::Plane(name, args, _), .. })) => self.plane(*l, name, args),
                // The barrier itself: the next piece starts when this one is done for all.
                Piece::Around(_) => {}
            }
        }
    }

    /// Lanes of a subgroup: the workgroup, or 128 of it, the most that WGSL allows.
    fn lanes(&self) -> usize {
        self.invocations().min(128)
    }

    /// A subgroup function: the values of all lanes, then the result of each. Only lanes inside the grid count.
    fn plane(&mut self, l: usize, name: &str, args: &[KExpr]) {
        let (n, lanes) = (self.invocations(), self.lanes());
        self.open("{");
        self.line(&format!("let mut __on = vec![false; {}];", n));
        for (i, a) in args.iter().enumerate() {
            self.line(&format!("let mut __a{} = vec![{}; {}];", i, self.zero(&a.ty), n));
        }
        self.open(&format!("for __l in 0..{}usize {{", n));
        self.line(&self.invocation());
        self.line("__on[__l] = __in;");
        for (i, a) in args.iter().enumerate() {
            self.line(&format!("__a{}[__l] = {};", i, self.e(a)));
        }
        self.close();
        self.open(&format!("for __l in 0..{}usize {{", n));
        self.line(&format!("let __p = __l / {lanes} * {lanes}..(__l / {lanes} * {lanes} + {lanes}).min({n});"));
        let from = |lane: &str| format!("*__a0[__p].get({}).unwrap_or(&0.0)", lane);
        let value = match name {
            "plane_reduce_sum" => "__p.filter(|i| __on[*i]).map(|i| __a0[i]).sum()".to_string(),
            "plane_prefix_sum" => "(__p.start..__l).filter(|i| __on[*i]).map(|i| __a0[i]).sum()".to_string(),
            "plane_reduce_min" => "__p.filter(|i| __on[*i]).map(|i| __a0[i]).fold(f32::MAX, f32::min)".to_string(),
            "plane_reduce_max" => "__p.filter(|i| __on[*i]).map(|i| __a0[i]).fold(f32::MIN, f32::max)".to_string(),
            "plane_any" => "__p.clone().any(|i| __on[i] && __a0[i])".to_string(),
            "plane_all" => "__p.clone().all(|i| !__on[i] || __a0[i])".to_string(),
            "plane_shuffle" | "plane_broadcast" => from("__a1[__l] as usize"),
            "plane_shuffle_xor" => from("(__l - __p.start) ^ __a1[__l] as usize").replace("[__p]", "[__p.clone()]"),
            _ => "__l == __p.start".to_string(),
        };
        self.line(&format!("{} = {};", self.var(l), value));
        self.close();
        self.close();
    }

    fn run(&mut self, body: &[S]) {
        let (leaves, returns) = (leaves_loop(body), self.done && any_stmt(body, &|s| matches!(s, S::Return(_))));
        if leaves {
            self.line("let mut __leave = 0u8;");
        }
        self.open(&format!("for __l in 0..{}usize {{", self.invocations()));
        if self.done {
            self.line("if __done[__l] { continue; }");
        }
        self.line(&self.invocation());
        self.open("'__inv: {");
        self.stmts(body);
        self.close();
        self.close();
        if returns {
            self.line("if __done.iter().all(|d| *d) { break '__group; }");
        }
        if leaves {
            self.line("if __leave == 1 { break; }");
            self.line("if __leave == 2 { continue; }");
        }
    }

    // -----------------------------------------------------------------------------------------
    // Statements and expressions

    fn stmts(&mut self, body: &[S]) {
        for s in body {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &S) {
        match s {
            S::Let(l, e) if self.kept[*l] => self.line(&format!("{} = {};", self.var(*l), self.e(e))),
            S::Let(l, e) => {
                let v = &self.f.locals[*l];
                self.line(&format!("let {}{} = {};", if v.assigned { "mut " } else { "" }, v.name, self.e(e)));
            }
            S::Later(l) if self.kept[*l] => {}
            S::Later(l) => {
                let v = &self.f.locals[*l];
                self.line(&format!("let mut {}: {};", v.name, self.ty(&v.ty)));
            }
            S::Set(place, e) => self.set(place, e),
            S::If(c, a, b) => {
                self.open(&format!("if {} {{", self.e(c)));
                self.stmts(a);
                if !b.is_empty() {
                    self.indent -= 1;
                    self.open("} else {");
                    self.stmts(b);
                }
                self.close();
            }
            S::For { var, start, end, inclusive, body } => {
                let dots = if *inclusive { "..=" } else { ".." };
                self.open(&format!("for {} in {}{}{} {{", self.var(*var), self.e(start), dots, self.e(end)));
                self.in_loop(body);
            }
            S::While { before, cond, body } => {
                self.open("loop {");
                self.loops += 1;
                self.stmts(before);
                self.line(&format!("if !{} {{ break; }}", self.e(cond)));
                self.loops -= 1;
                self.in_loop(body);
            }
            S::Break if self.loops > 0 => self.line("break;"),
            S::Continue if self.loops > 0 => self.line("continue;"),
            S::Break => self.line("__leave = 1; break '__inv;"),
            S::Continue => self.line("__leave = 2; break '__inv;"),
            S::Return(Some(e)) => self.line(&format!("return {};", self.e(e))),
            S::Return(None) if !self.f.is_kernel => self.line("return;"),
            S::Return(None) if self.done => self.line("__done[__l] = true; break '__inv;"),
            S::Return(None) => self.line("break '__inv;"),
            S::Barrier(_) => {}
            S::Do(KExpr { kind: Kind::Call(name, args), .. }) if name == "tex_store_2d" => {
                let only = if self.f.in_groups { "if __in " } else { "" };
                self.line(&format!("{}{{ tex_store_2d({}, {}, {}); }}", only, self.e(&args[0]), self.e(&args[1]), self.e(&args[2])));
            }
            S::Do(e) => self.line(&format!("let _ = {};", self.e(e))),
        }
    }

    fn in_loop(&mut self, body: &[S]) {
        self.loops += 1;
        self.stmts(body);
        self.loops -= 1;
        self.close();
    }

    fn set(&mut self, place: &Place, e: &KExpr) {
        let lane = |l: &Option<u8>| l.map_or(String::new(), |l| format!(".{}", lane(l)));
        let value = self.e(e);
        let text = match place {
            Place::Local(l, at) => format!("{}{} = {};", self.var(*l), lane(at), value),
            Place::Elem(b, i, at) => {
                let wide = matches!(self.f.bufs[*b].kind, BufKind::Slice { wide: true, .. });
                let set = format!("{}[{} as usize]{} = {}{};", self.f.bufs[*b].name, self.e(i), lane(at), value, if wide { " as usize" } else { "" });
                let buffer = matches!(self.f.bufs[*b].kind, BufKind::Slice { .. });
                if buffer && self.f.in_groups { format!("if __in {{ {} }}", set) } else { set }
            }
            Place::Tile(b, y, x) => format!("{} = {};", self.tile(*b, y, x), value),
        };
        self.line(&text);
    }

    fn tile(&self, b: usize, y: &KExpr, x: &KExpr) -> String {
        let BufKind::Tile { h, w, .. } = self.f.bufs[b].kind else { unreachable!("the tree says it is a tile") };
        let test = "index out of range in a `@shared_tile`";
        format!("{}[({{ let (__y, __x) = ({}, {}); assert!(__y < {h} && __x < {w}, \"{test}\"); __y * {w} + __x }}) as usize]", self.f.bufs[b].name, self.e(y), self.e(x))
    }

    fn var(&self, l: usize) -> String {
        let name = &self.f.locals[l].name;
        if self.kept[l] { format!("{}[__l]", name) } else { name.clone() }
    }

    fn ty(&self, t: &KTy) -> String {
        t.to_string()
    }

    fn zero(&self, t: &KTy) -> String {
        match t {
            KTy::F32 => "0.0f32".to_string(),
            KTy::I32 => "0i32".to_string(),
            KTy::U32 => "0u32".to_string(),
            KTy::Bool => "false".to_string(),
            KTy::Vec(n) => format!("vec{}({})", n, vec!["0.0"; *n as usize].join(", ")),
            KTy::VecU(n) => format!("vec{}u({})", n, vec!["0"; *n as usize].join(", ")),
            KTy::Struct(n) => self.f.zeros.get(n).cloned().unwrap_or_default(),
            KTy::Place => String::new(),
        }
    }

    /// Text that can stand next to any operator.
    fn e(&self, x: &KExpr) -> String {
        let list = |args: &[KExpr]| args.iter().map(|a| self.e(a)).collect::<Vec<_>>().join(", ");
        match &x.kind {
            Kind::Num(n) => number(*n),
            Kind::Const(i) => {
                let c = &self.k.consts[*i];
                if c.wide { format!("({} as u32)", c.name) } else { c.name.clone() }
            }
            Kind::Local(l) => self.var(*l),
            Kind::Var(Var::Lane) => format!("((__l % {}) as u32)", self.lanes()),
            Kind::Var(Var::PlaneSize) => format!("{}u32", self.lanes()),
            Kind::Var(v) => v.name().to_string(),
            Kind::Neg(a) if a.ty == KTy::I32 => format!("{}.wrapping_neg()", self.e(a)),
            Kind::Neg(a) => format!("(-{})", self.e(a)),
            Kind::Not(a) => format!("(!{})", self.e(a)),
            Kind::Bin(op, a, b) => self.bin(*op, a, b),
            Kind::Cast(a) => format!("({} as {})", self.e(a), self.ty(&x.ty)),
            Kind::Len(b) => format!("({}.len() as u32)", self.f.bufs[*b].name),
            Kind::Load(b, i) => self.load(*b, i, &x.ty),
            Kind::Tile(b, y, i) => self.tile(*b, y, i),
            Kind::Lanes(v, ls) if ls.len() == 1 => format!("{}.{}", self.e(v), lane(ls[0])),
            Kind::Lanes(v, ls) => {
                let lanes: Vec<String> = ls.iter().map(|l| format!("__v.{}", lane(*l))).collect();
                format!("({{ let __v = {}; vec{}({}) }})", self.e(v), ls.len(), lanes.join(", "))
            }
            Kind::Field(v, name) => format!("{}.{}", self.e(v), name),
            Kind::Call(name, args) => match name.as_str() {
                "abs" => format!("{}.wrapping_abs()", self.e(&args[0])),
                "count_ones" | "leading_zeros" | "trailing_zeros" | "reverse_bits" => format!("{}.{}()", self.e(&args[0]), name),
                _ if name.starts_with("tex_") => format!("{}(&{})", name, list(args)),
                _ => format!("{}({})", name, list(args)),
            },
            Kind::Plane(..) => unreachable!("`plane` writes it"),
            Kind::Fn(name, args) => {
                let wide = |i: usize| self.k.get(name).is_some_and(|f| f.scalars.iter().any(|s| s.param == i && s.wide));
                let args: Vec<String> = args.iter().enumerate().map(|(i, a)| format!("{}{}", self.e(a), if wide(i) { " as usize" } else { "" })).collect();
                format!("__smp_gpu_{}({})", name, args.join(", "))
            }
            Kind::Diff(name, args) => {
                let args: Vec<String> = args.iter().map(|(a, wide)| format!("{}{}", self.e(a), if *wide { " as usize" } else { "" })).collect();
                format!("{}({})", name, args.join(", "))
            }
            Kind::Select(c, a, b) => format!("(if {} {{ {} }} else {{ {} }})", self.e(c), self.e(a), self.e(b)),
            Kind::Buf(b) => self.f.bufs[*b].name.clone(),
        }
    }

    fn load(&self, b: usize, i: &KExpr, ty: &KTy) -> String {
        let (name, i) = (&self.f.bufs[b].name, self.e(i));
        let narrow = |x: String| match self.f.bufs[b].kind {
            BufKind::Slice { wide: true, .. } => format!("u32::try_from({}).expect(\"a `usize` is a `u32` in GPU code\")", x),
            _ => x,
        };
        if self.f.in_groups && matches!(self.f.bufs[b].kind, BufKind::Slice { .. }) {
            // An invocation outside the grid is there for the shared memory only.
            return format!("({{ let __i = {} as usize; if __in || __i < {}.len() {{ {} }} else {{ {} }} }})", i, name, narrow(format!("{}[__i]", name)), self.zero(ty));
        }
        narrow(format!("{}[{} as usize]", name, i))
    }

    fn bin(&self, op: BinOp, a: &KExpr, b: &KExpr) -> String {
        let (x, y) = (self.e(a), self.e(b));
        if !a.ty.is_int() {
            return format!("({} {} {})", x, op.as_str(), y);
        }
        let zero = self.zero(&a.ty);
        match op {
            BinOp::Add => format!("{}.wrapping_add({})", x, y),
            BinOp::Sub => format!("{}.wrapping_sub({})", x, y),
            BinOp::Mul => format!("{}.wrapping_mul({})", x, y),
            BinOp::Shl => format!("{}.wrapping_shl({})", x, y),
            BinOp::Shr => format!("{}.wrapping_shr({})", x, y),
            BinOp::Div => format!("({{ let (__a, __b) = ({}, {}); if __b == 0 {{ __a }} else {{ __a.wrapping_div(__b) }} }})", x, y),
            BinOp::Mod => format!("({{ let (__a, __b) = ({}, {}); if __b == 0 {{ {} }} else {{ __a.wrapping_rem(__b) }} }})", x, y, zero),
            _ => format!("({} {} {})", x, op.as_str(), y),
        }
    }
}

pub fn lane(l: u8) -> &'static str {
    ["x", "y", "z", "w"][l as usize]
}

fn number(n: Num) -> String {
    match n {
        Num::F(v) if v.is_sign_negative() => format!("({:?}f32)", v),
        Num::F(v) => format!("{:?}f32", v),
        Num::I(i32::MIN) => "i32::MIN".to_string(),
        Num::I(v) if v < 0 => format!("({}i32)", v),
        Num::I(v) => format!("{}i32", v),
        Num::U(v) => format!("{}u32", v),
        Num::B(b) => b.to_string(),
    }
}
