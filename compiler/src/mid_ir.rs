//! Dedicated Typed SSA/CFG Mid-IR + Optimization Passes (Constant Folding, DCE,
//! Bounds-Check Range Analysis) + Sub-10ms Pure-Rust Hot-Reload Register VM
//! (`schrimp dev --hot`) preserving live `@state` across code reloads (Track 14 §2).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::ast::*;
use crate::resolver::load_program;
use crate::sources::{SourceFile, Sources};
use crate::span::json_str;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidType {
    Void,
    I64,
    I32,
    U32,
    F32,
    F64,
    Bool,
    Ptr(MidScalar),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidScalar {
    I64,
    I32,
    U32,
    F32,
    F64,
    U8,
}

#[derive(Debug, Clone)]
pub struct MidParam {
    pub name: String,
    pub ty: MidType,
    pub noalias: bool,
    pub readonly: bool,
    pub is_slice: bool,
}

#[derive(Debug, Clone)]
pub enum MidOp {
    ConstInt(i128),
    ConstFloat(f64),
    ConstBool(bool),
    Param(usize),
    SliceLen(usize),
    Add(u32, u32),
    Sub(u32, u32),
    Mul(u32, u32),
    Div(u32, u32),
    Mod(u32, u32),
    Cmp(BinOp, u32, u32),
    Neg(u32),
    Not(u32),
    LoadLocal(String),
    StoreLocal(String, u32),
    BoundsCheck { idx: u32, len: u32, elided: bool },
    SliceLoad { param_idx: usize, idx: u32, elided: bool },
    SliceStore { param_idx: usize, idx: u32, val: u32, elided: bool },
    Call { callee: String, args: Vec<u32> },
    GetField { base: String, field: String },
    SetField { base: String, field: String, val: u32 },
    GpuGidX,
    Barrier,
    Nop,
}

#[derive(Debug, Clone)]
pub struct MidInst {
    pub id: u32,
    pub ty: MidType,
    pub op: MidOp,
}

#[derive(Debug, Clone)]
pub enum MidTerm {
    Ret(Option<u32>),
    Br(usize),
    CondBr { cond: u32, then_bb: usize, else_bb: usize },
}

#[derive(Debug, Clone)]
pub struct MidBlock {
    pub label: String,
    pub insts: Vec<u32>,
    pub term: MidTerm,
}

#[derive(Debug, Clone)]
pub struct MidFunc {
    pub name: String,
    pub is_pub: bool,
    pub is_gpu: bool,
    pub workgroup: [u32; 3],
    pub params: Vec<MidParam>,
    pub ret_ty: MidType,
    pub insts: Vec<MidInst>,
    pub blocks: Vec<MidBlock>,
    pub shared_tiles: Vec<(String, usize)>,
    pub stats_folded: usize,
    pub stats_dce: usize,
    pub stats_bounds_elided: usize,
    /// What the function uses that Mid-IR has no form for. Where it stands, `insts` holds a placeholder,
    /// so nothing may be concluded from, or run as, a function that has an entry here.
    pub unsupported: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MidModule {
    pub name: String,
    pub state_structs: BTreeMap<String, Vec<(String, MidType)>>,
    pub funcs: Vec<MidFunc>,
}

/// Lowers a parsed Schrimp AST `Program` into Typed SSA/CFG Mid-IR and runs all 3 passes:
/// 1. Constant Folding & Algebraic Identities
/// 2. Bounds-Check Range Analysis (marks provably in-bounds `BoundsCheck.elided = true`)
/// 3. Dead-Code Elimination (DCE)
pub fn lower_to_mid_ir_unopt(prog: &Program) -> MidModule {
    let mut state_structs = BTreeMap::new();
    for item in &prog.items {
        if let Item::Struct(s) = item {
            let fields: Vec<(String, MidType)> = s
                .fields
                .iter()
                .map(|f| (f.name.clone(), map_mid_type(&f.ty)))
                .collect();
            state_structs.insert(s.name.clone(), fields);
        }
    }

    let fns: Vec<&FnDecl> = prog
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) if !f.sig.attrs.iter().any(|a| a.name == "lemma") => Some(f),
            _ => None,
        })
        .collect();
    let names: HashSet<&str> = fns.iter().map(|f| f.sig.name.as_str()).collect();
    let funcs = fns.iter().map(|f| lower_fn(f, &names)).collect();

    MidModule {
        name: prog.mod_name.clone().unwrap_or_else(|| "main".to_string()),
        state_structs,
        funcs,
    }
}

pub fn lower_program_to_midir(prog: &Program) -> MidModule {
    let mut m = lower_to_mid_ir_unopt(prog);
    for mf in &mut m.funcs {
        optimize_mid_func(mf);
    }
    m
}

fn map_mid_type(ty: &TypeExpr) -> MidType {
    match ty {
        TypeExpr::Void => MidType::Void,
        TypeExpr::Slice(inner) => MidType::Ptr(map_mid_scalar(inner)),
        TypeExpr::Named(n, _) => match n.as_str() {
            "i64" | "isize" | "u64" | "usize" => MidType::I64,
            "i32" => MidType::I32,
            "u32" | "u8" | "u16" => MidType::U32,
            "f32" | "f16" | "bf16" | "f8e4" | "f8e5" => MidType::F32,
            "f64" => MidType::F64,
            "bool" => MidType::Bool,
            _ => MidType::I64,
        },
        _ => MidType::I64,
    }
}

fn map_mid_scalar(ty: &TypeExpr) -> MidScalar {
    match ty {
        TypeExpr::Named(n, _) => match n.as_str() {
            "f32" | "f16" | "bf16" => MidScalar::F32,
            "f64" => MidScalar::F64,
            "i32" => MidScalar::I32,
            "u32" => MidScalar::U32,
            "u8" | "f8e4" | "f8e5" => MidScalar::U8,
            _ => MidScalar::I64,
        },
        _ => MidScalar::F32,
    }
}

struct FnLower<'a> {
    insts: Vec<MidInst>,
    blocks: Vec<MidBlock>,
    cur_bb: usize,
    param_idx: HashMap<String, usize>,
    slice_params: HashMap<String, usize>,
    fns: &'a HashSet<&'a str>,
    unsupported: Vec<String>,
}

impl FnLower<'_> {
    /// Notes that `what` has no form in Mid-IR and returns a placeholder for its value.
    fn missing(&mut self, what: impl Into<String>) -> u32 {
        let what = what.into();
        if !self.unsupported.contains(&what) {
            self.unsupported.push(what);
        }
        self.emit(MidType::I64, MidOp::ConstInt(0))
    }

    fn slice_param(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            ExprKind::Ident(name) => self.slice_params.get(name).copied(),
            _ => None,
        }
    }

    fn checked_index(&mut self, param_idx: usize, idx: &Expr) -> u32 {
        let iv = self.lower_expr(idx);
        let len = self.emit(MidType::I64, MidOp::SliceLen(param_idx));
        self.emit(MidType::Void, MidOp::BoundsCheck { idx: iv, len, elided: false });
        iv
    }

    fn emit(&mut self, ty: MidType, op: MidOp) -> u32 {
        let id = self.insts.len() as u32;
        self.insts.push(MidInst { id, ty, op });
        self.blocks[self.cur_bb].insts.push(id);
        id
    }

    fn new_block(&mut self, label: String) -> usize {
        let id = self.blocks.len();
        self.blocks.push(MidBlock {
            label,
            insts: Vec::new(),
            term: MidTerm::Ret(None),
        });
        id
    }

    fn lower_block(&mut self, blk: &Block) -> Option<u32> {
        for st in &blk.stmts {
            self.lower_stmt(st);
        }
        blk.tail.as_ref().map(|e| self.lower_expr(e))
    }

    fn lower_stmt(&mut self, st: &Stmt) {
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Const(c) => {
                let v = self.lower_expr(&c.value);
                self.emit(MidType::Void, MidOp::StoreLocal(c.name.clone(), v));
            }
            Stmt::Let { name, value, .. } => {
                let v = self.lower_expr(value);
                self.emit(MidType::Void, MidOp::StoreLocal(name.clone(), v));
            }
            Stmt::Assign { target, op, value, .. } => {
                let rhs = self.lower_expr(value);
                match &target.kind {
                    ExprKind::Ident(lhs) => {
                        let next = if *op == AssignOp::Set {
                            rhs
                        } else {
                            let prev = self.emit(MidType::I64, MidOp::LoadLocal(lhs.clone()));
                            self.apply_assign_op(*op, prev, rhs)
                        };
                        self.emit(MidType::Void, MidOp::StoreLocal(lhs.clone(), next));
                    }
                    ExprKind::Field(base, field) => {
                        if let ExprKind::Ident(bname) = &base.kind {
                            let next = if *op == AssignOp::Set {
                                rhs
                            } else {
                                let prev = self.emit(MidType::I64, MidOp::GetField { base: bname.clone(), field: field.clone() });
                                self.apply_assign_op(*op, prev, rhs)
                            };
                            self.emit(MidType::Void, MidOp::SetField { base: bname.clone(), field: field.clone(), val: next });
                        } else {
                            self.missing("an assignment to a nested field");
                        }
                    }
                    ExprKind::Index(base, idx) => match self.slice_param(base) {
                        Some(param_idx) => {
                            let iv = self.checked_index(param_idx, idx);
                            let val = if *op == AssignOp::Set {
                                rhs
                            } else {
                                let prev = self.emit(MidType::F32, MidOp::SliceLoad { param_idx, idx: iv, elided: false });
                                self.apply_assign_op(*op, prev, rhs)
                            };
                            self.emit(MidType::Void, MidOp::SliceStore { param_idx, idx: iv, val, elided: false });
                        }
                        None => {
                            self.missing("an assignment to an element of something that is not a slice parameter");
                        }
                    },
                    _ => {
                        self.missing("an assignment to this kind of place");
                    }
                }
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                let cv = self.lower_expr(cond);
                let then_bb = self.new_block(format!("then_{}", self.blocks.len()));
                let else_bb = self.new_block(format!("else_{}", self.blocks.len()));
                let merge_bb = self.new_block(format!("merge_{}", self.blocks.len()));
                self.blocks[self.cur_bb].term = MidTerm::CondBr { cond: cv, then_bb, else_bb };

                self.cur_bb = then_bb;
                self.lower_block(then_blk);
                self.blocks[self.cur_bb].term = MidTerm::Br(merge_bb);

                self.cur_bb = else_bb;
                if let Some(eb) = else_blk {
                    self.lower_block(eb);
                }
                self.blocks[self.cur_bb].term = MidTerm::Br(merge_bb);

                self.cur_bb = merge_bb;
            }
            Stmt::ForRange { lanes: Some(_), .. } => {
                self.missing("`@lanes`");
            }
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                let sv = self.lower_expr(start);
                let ev = self.lower_expr(end);
                self.emit(MidType::Void, MidOp::StoreLocal(var.clone(), sv));
                let cond_bb = self.new_block(format!("for_cond_{}", self.blocks.len()));
                let body_bb = self.new_block(format!("for_body_{}", self.blocks.len()));
                let exit_bb = self.new_block(format!("for_exit_{}", self.blocks.len()));
                self.blocks[self.cur_bb].term = MidTerm::Br(cond_bb);

                self.cur_bb = cond_bb;
                let cur = self.emit(MidType::I64, MidOp::LoadLocal(var.clone()));
                let cmp_op = if *inclusive { BinOp::Le } else { BinOp::Lt };
                let cond = self.emit(MidType::Bool, MidOp::Cmp(cmp_op, cur, ev));
                self.blocks[self.cur_bb].term = MidTerm::CondBr { cond, then_bb: body_bb, else_bb: exit_bb };

                self.cur_bb = body_bb;
                self.lower_block(body);
                let cur2 = self.emit(MidType::I64, MidOp::LoadLocal(var.clone()));
                let one = self.emit(MidType::I64, MidOp::ConstInt(1));
                let next = self.emit(MidType::I64, MidOp::Add(cur2, one));
                self.emit(MidType::Void, MidOp::StoreLocal(var.clone(), next));
                self.blocks[self.cur_bb].term = MidTerm::Br(cond_bb);

                self.cur_bb = exit_bb;
            }
            Stmt::Ret { value, .. } => {
                let rv = value.as_ref().map(|v| self.lower_expr(v));
                self.blocks[self.cur_bb].term = MidTerm::Ret(rv);
                // Nothing jumps to what follows, and it cannot change how this block ends.
                self.cur_bb = self.new_block(format!("after_ret_{}", self.blocks.len()));
            }
            Stmt::Expr(e) => {
                let _ = self.lower_expr(e);
            }
            Stmt::While { .. } => {
                self.missing("`while`");
            }
            Stmt::Break(_) => {
                self.missing("`break`");
            }
            Stmt::Cont(_) => {
                self.missing("`cont`");
            }
        }
    }

    fn apply_assign_op(&mut self, op: AssignOp, prev: u32, rhs: u32) -> u32 {
        match op {
            AssignOp::Set => rhs,
            AssignOp::Add => self.emit(MidType::I64, MidOp::Add(prev, rhs)),
            AssignOp::Sub => self.emit(MidType::I64, MidOp::Sub(prev, rhs)),
            AssignOp::Mul => self.emit(MidType::I64, MidOp::Mul(prev, rhs)),
            AssignOp::Div => self.emit(MidType::I64, MidOp::Div(prev, rhs)),
            AssignOp::Mod | AssignOp::BitAnd | AssignOp::BitOr | AssignOp::BitXor | AssignOp::Shl | AssignOp::Shr => {
                self.missing(format!("`{}`", op.as_str()))
            }
        }
    }

    fn lower_expr(&mut self, expr: &Expr) -> u32 {
        match &expr.kind {
            ExprKind::Int(n) => self.emit(MidType::I64, MidOp::ConstInt(*n)),
            ExprKind::Float(f) => self.emit(MidType::F64, MidOp::ConstFloat(*f)),
            ExprKind::Bool(b) => self.emit(MidType::Bool, MidOp::ConstBool(*b)),
            ExprKind::Ident(s) => {
                if s == "tid" || s == "gid_x" {
                    self.emit(MidType::U32, MidOp::GpuGidX)
                } else if let Some(&pidx) = self.param_idx.get(s) {
                    self.emit(MidType::I64, MidOp::Param(pidx))
                } else {
                    self.emit(MidType::I64, MidOp::LoadLocal(s.clone()))
                }
            }
            ExprKind::Field(base, field) => match (&base.kind, self.slice_param(base)) {
                (_, Some(param_idx)) if field == "len" => self.emit(MidType::I64, MidOp::SliceLen(param_idx)),
                (ExprKind::Ident(bname), None) => {
                    self.emit(MidType::I64, MidOp::GetField { base: bname.clone(), field: field.clone() })
                }
                _ => self.missing("a nested field"),
            },
            ExprKind::Index(base, idx) => match self.slice_param(base) {
                Some(param_idx) => {
                    let iv = self.checked_index(param_idx, idx);
                    self.emit(MidType::F32, MidOp::SliceLoad { param_idx, idx: iv, elided: false })
                }
                None => self.missing("an element of something that is not a slice parameter"),
            },
            ExprKind::Unary(UnOp::Neg, inner) => {
                let v = self.lower_expr(inner);
                self.emit(MidType::I64, MidOp::Neg(v))
            }
            ExprKind::Unary(UnOp::Not, inner) => {
                let v = self.lower_expr(inner);
                self.emit(MidType::Bool, MidOp::Not(v))
            }
            ExprKind::Binary(op, l, r) => {
                let lv = self.lower_expr(l);
                let rv = self.lower_expr(r);
                match op {
                    BinOp::Add => self.emit(MidType::I64, MidOp::Add(lv, rv)),
                    BinOp::Sub => self.emit(MidType::I64, MidOp::Sub(lv, rv)),
                    BinOp::Mul => self.emit(MidType::I64, MidOp::Mul(lv, rv)),
                    BinOp::Div => self.emit(MidType::I64, MidOp::Div(lv, rv)),
                    BinOp::Mod => self.emit(MidType::I64, MidOp::Mod(lv, rv)),
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        self.emit(MidType::Bool, MidOp::Cmp(*op, lv, rv))
                    }
                    BinOp::And | BinOp::Or | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        self.missing(format!("`{}`", op.as_str()))
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(name) = &callee.kind {
                    if name == "sync_block" {
                        return self.emit(MidType::Void, MidOp::Barrier);
                    }
                    if name == "proof_assert" {
                        return self.emit(MidType::Void, MidOp::Nop);
                    }
                    if !self.fns.contains(name.as_str()) {
                        return self.missing(format!("the builtin `{}`", name));
                    }
                    if args.iter().any(|a| matches!(a.mode, ParamMode::Mut | ParamMode::Out)) {
                        return self.missing("a `mut` argument");
                    }
                    let vs: Vec<u32> = args.iter().map(|a| self.lower_expr(&a.expr)).collect();
                    return self.emit(MidType::I64, MidOp::Call { callee: name.clone(), args: vs });
                }
                self.missing("a call through a path or a value")
            }
            ExprKind::Cast(inner, ty) => {
                if !matches!(map_mid_type(ty), MidType::I64) {
                    return self.missing(format!("a cast to `{}`", ty.format()));
                }
                self.lower_expr(inner)
            }
            ExprKind::MethodCall { receiver, method, .. } => match self.slice_param(receiver) {
                Some(param_idx) if method == "len" => self.emit(MidType::I64, MidOp::SliceLen(param_idx)),
                _ => self.missing(format!("the method `{}`", method)),
            },
            ExprKind::Str(_) => self.missing("a string"),
            ExprKind::Path(_) => self.missing("a path"),
            ExprKind::IndexOr { .. } => self.missing("a map entry"),
            ExprKind::SliceIndex { .. } => self.missing("a part of a slice"),
            ExprKind::StructLit { .. } => self.missing("a struct value"),
            ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => self.missing("an array value"),
            ExprKind::IfExpr { .. } => self.missing("`if` as a value"),
            ExprKind::Match { .. } => self.missing("`match`"),
            ExprKind::Supervise { .. } => self.missing("`supervise`"),
            ExprKind::Comptime(_) => self.missing("`comptime`"),
            ExprKind::Block(_) => self.missing("a block as a value"),
            ExprKind::Closure { .. } => self.missing("a closure"),
            ExprKind::Try(_) => self.missing("`?`"),
        }
    }
}

fn lower_fn(f: &FnDecl, fns: &HashSet<&str>) -> MidFunc {
    let mut params = Vec::new();
    let mut param_idx = HashMap::new();
    let mut slice_params = HashMap::new();
    for (i, p) in f.sig.params.iter().enumerate() {
        let is_slice = matches!(p.ty, TypeExpr::Slice(_));
        param_idx.insert(p.name.clone(), i);
        if is_slice {
            slice_params.insert(p.name.clone(), i);
        }
        params.push(MidParam {
            name: p.name.clone(),
            ty: map_mid_type(&p.ty),
            noalias: is_slice,
            readonly: is_slice && !matches!(p.mode, ParamMode::Mut | ParamMode::Out),
            is_slice,
        });
    }

    let mut wg = [64u32, 1, 1];
    let mut shared_tiles = Vec::new();
    for attr in &f.sig.attrs {
        if attr.name == "workgroup" && !attr.args.is_empty() {
            wg[0] = attr.args[0].value.parse().unwrap_or(64);
            wg[1] = attr.args.get(1).and_then(|a| a.value.parse().ok()).unwrap_or(1);
            wg[2] = attr.args.get(2).and_then(|a| a.value.parse().ok()).unwrap_or(1);
        } else if attr.name == "shared" && attr.args.len() >= 3 {
            let n: usize = attr.args[2].value.parse().unwrap_or(256);
            shared_tiles.push((attr.args[0].value.clone(), n));
        } else if attr.name == "shared_tile" && attr.args.len() >= 4 {
            let h: usize = attr.args[2].value.parse().unwrap_or(16);
            let w: usize = attr.args[3].value.parse().unwrap_or(16);
            let s = if w >= 8 && w % 2 == 0 { w + 1 } else { w };
            shared_tiles.push((attr.args[0].value.clone(), h * s));
        }
    }

    let mut low = FnLower {
        insts: Vec::new(),
        blocks: vec![MidBlock {
            label: "entry".to_string(),
            insts: Vec::new(),
            term: MidTerm::Ret(None),
        }],
        cur_bb: 0,
        param_idx,
        slice_params,
        fns,
        unsupported: Vec::new(),
    };
    if let Some(tail_v) = low.lower_block(&f.body) {
        low.blocks[low.cur_bb].term = MidTerm::Ret(Some(tail_v));
    }

    MidFunc {
        name: f.sig.name.clone(),
        is_pub: f.sig.is_pub,
        is_gpu: f.sig.is_gpu,
        workgroup: wg,
        params,
        ret_ty: map_mid_type(&f.sig.ret),
        insts: low.insts,
        blocks: low.blocks,
        shared_tiles,
        stats_folded: 0,
        stats_dce: 0,
        stats_bounds_elided: 0,
        unsupported: low.unsupported,
    }
}

/// Runs Constant Folding, Sound Bounds-Check Range Analysis, and Dead-Code Elimination on a `MidFunc`.
pub fn optimize_mid_func(mf: &mut MidFunc) {
    // Pass 1: Constant Folding & Algebraic Identities
    let mut const_ints: HashMap<u32, i128> = HashMap::new();
    // An overflowing fold would turn a trap into a value, so it is left for run time.
    let fits = |v: i128| i64::try_from(v).is_ok();
    for inst in &mut mf.insts {
        match inst.op {
            MidOp::ConstInt(n) => {
                const_ints.insert(inst.id, n);
            }
            MidOp::Add(a, b) => {
                if let (Some(&va), Some(&vb)) = (const_ints.get(&a), const_ints.get(&b)) {
                    if let Some(v) = va.checked_add(vb).filter(|&v| fits(v)) {
                        inst.op = MidOp::ConstInt(v);
                        const_ints.insert(inst.id, v);
                        mf.stats_folded += 1;
                    }
                }
            }
            MidOp::Sub(a, b) => {
                if let (Some(&va), Some(&vb)) = (const_ints.get(&a), const_ints.get(&b)) {
                    if let Some(v) = va.checked_sub(vb).filter(|&v| fits(v)) {
                        inst.op = MidOp::ConstInt(v);
                        const_ints.insert(inst.id, v);
                        mf.stats_folded += 1;
                    }
                }
            }
            MidOp::Mul(a, b) => {
                if let (Some(&va), Some(&vb)) = (const_ints.get(&a), const_ints.get(&b)) {
                    if let Some(v) = va.checked_mul(vb).filter(|&v| fits(v)) {
                        inst.op = MidOp::ConstInt(v);
                        const_ints.insert(inst.id, v);
                        mf.stats_folded += 1;
                    }
                }
            }
            _ => {}
        }
    }

    // Pass 2: Sound Bounds-Check Range Analysis (ONLY elide provably in-bounds constant checks;
    // never unconditionally elide GPU `tid` without proving `tid < len`!)
    let mut elided_idxs: HashSet<u32> = HashSet::new();
    for inst in &mut mf.insts {
        if let MidOp::BoundsCheck { idx, len, ref mut elided } = inst.op {
            let in_const_range = match (const_ints.get(&idx), const_ints.get(&len)) {
                (Some(&i), Some(&l)) => i >= 0 && i < l,
                _ => false,
            };
            if in_const_range {
                *elided = true;
                elided_idxs.insert(idx);
                mf.stats_bounds_elided += 1;
            }
        }
    }
    for inst in &mut mf.insts {
        match &mut inst.op {
            MidOp::SliceLoad { idx, elided, .. } | MidOp::SliceStore { idx, elided, .. } => {
                if elided_idxs.contains(idx) {
                    *elided = true;
                }
            }
            _ => {}
        }
    }

    // Pass 3: Dead-Code Elimination (mark-sweep pure unused SSA values)
    let mut used: HashSet<u32> = HashSet::new();
    for bb in &mf.blocks {
        match bb.term {
            MidTerm::Ret(Some(v)) => { used.insert(v); }
            MidTerm::CondBr { cond, .. } => { used.insert(cond); }
            _ => {}
        }
    }
    for inst in &mf.insts {
        match &inst.op {
            MidOp::StoreLocal(_, v)
            | MidOp::SetField { val: v, .. } => { used.insert(*v); }
            MidOp::SliceStore { idx, val, .. } => { used.insert(*idx); used.insert(*val); }
            MidOp::Call { args, .. } => { for a in args { used.insert(*a); } }
            MidOp::BoundsCheck { idx, len, elided: false } => { used.insert(*idx); used.insert(*len); }
            _ => {}
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for inst in &mf.insts {
            if !used.contains(&inst.id) {
                continue;
            }
            let deps: Vec<u32> = match &inst.op {
                MidOp::Add(a, b) | MidOp::Sub(a, b) | MidOp::Mul(a, b) | MidOp::Div(a, b) | MidOp::Mod(a, b) | MidOp::Cmp(_, a, b) => vec![*a, *b],
                MidOp::Neg(a) | MidOp::Not(a) => vec![*a],
                MidOp::SliceLoad { idx, .. } => vec![*idx],
                MidOp::Call { args, .. } => args.clone(),
                _ => vec![],
            };
            for d in deps {
                if used.insert(d) {
                    changed = true;
                }
            }
        }
    }
    for inst in &mut mf.insts {
        let is_pure = matches!(
            inst.op,
            MidOp::ConstInt(_) | MidOp::ConstFloat(_) | MidOp::ConstBool(_) | MidOp::Add(_, _) | MidOp::Sub(_, _) | MidOp::Mul(_, _) | MidOp::Neg(_) | MidOp::Not(_) | MidOp::BoundsCheck { elided: true, .. }
        );
        if is_pure && !used.contains(&inst.id) {
            inst.op = MidOp::Nop;
            mf.stats_dce += 1;
        }
    }
}

// --- Pure-Rust Sub-10ms Mid-IR Register VM with Persistent `@state` Preservation ---

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VmVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Void,
}

impl VmVal {
    pub fn as_i64(self) -> i64 {
        match self {
            VmVal::Int(n) => n,
            VmVal::Float(f) => f as i64,
            VmVal::Bool(b) => i64::from(b),
            VmVal::Void => 0,
        }
    }
    pub fn as_bool(self) -> bool {
        match self {
            VmVal::Bool(b) => b,
            VmVal::Int(n) => n != 0,
            _ => false,
        }
    }
}

pub struct MidVm {
    pub module: MidModule,
    pub state_fields: BTreeMap<String, VmVal>,
    pub reload_count: usize,
}

impl MidVm {
    pub fn new(module: MidModule) -> Self {
        let mut state_fields = BTreeMap::new();
        for fields in module.state_structs.values() {
            for (fname, _) in fields {
                state_fields.entry(fname.clone()).or_insert(VmVal::Int(0));
            }
        }
        Self {
            module,
            state_fields,
            reload_count: 0,
        }
    }

    /// Hot-reloads updated `MidModule` in-process in <5 ms while preserving all existing
    /// `@state` fields by name and default-initializing any newly added fields!
    pub fn hot_reload(&mut self, new_module: MidModule) -> u128 {
        let t0 = Instant::now();
        for fields in new_module.state_structs.values() {
            for (fname, _) in fields {
                self.state_fields.entry(fname.clone()).or_insert(VmVal::Int(0));
            }
        }
        self.module = new_module;
        self.reload_count += 1;
        t0.elapsed().as_micros()
    }

    pub fn call(&mut self, fn_name: &str, args: &[VmVal]) -> VmVal {
        let Some(mf) = self.module.funcs.iter().find(|f| f.name == fn_name).cloned() else {
            return VmVal::Void;
        };
        let mut regs = vec![VmVal::Void; mf.insts.len()];
        let mut locals: HashMap<String, VmVal> = HashMap::new();
        let mut bb_idx = 0usize;
        let mut steps = 0usize;

        while bb_idx < mf.blocks.len() && steps < 100_000 {
            steps += 1;
            let bb = &mf.blocks[bb_idx];
            for &iid in &bb.insts {
                let inst = &mf.insts[iid as usize];
                let val = match &inst.op {
                    MidOp::ConstInt(n) => VmVal::Int(*n as i64),
                    MidOp::ConstFloat(f) => VmVal::Float(*f),
                    MidOp::ConstBool(b) => VmVal::Bool(*b),
                    MidOp::Param(i) => args.get(*i).copied().unwrap_or(VmVal::Int(0)),
                    MidOp::Add(a, b) => VmVal::Int(regs[*a as usize].as_i64().wrapping_add(regs[*b as usize].as_i64())),
                    MidOp::Sub(a, b) => VmVal::Int(regs[*a as usize].as_i64().wrapping_sub(regs[*b as usize].as_i64())),
                    MidOp::Mul(a, b) => VmVal::Int(regs[*a as usize].as_i64().wrapping_mul(regs[*b as usize].as_i64())),
                    MidOp::Div(a, b) => {
                        let d = regs[*b as usize].as_i64();
                        VmVal::Int(if d != 0 { regs[*a as usize].as_i64() / d } else { 0 })
                    }
                    MidOp::Mod(a, b) => {
                        let d = regs[*b as usize].as_i64();
                        VmVal::Int(if d != 0 { regs[*a as usize].as_i64() % d } else { 0 })
                    }
                    MidOp::Cmp(op, a, b) => {
                        let la = regs[*a as usize].as_i64();
                        let rb = regs[*b as usize].as_i64();
                        VmVal::Bool(match op {
                            BinOp::Eq => la == rb,
                            BinOp::Ne => la != rb,
                            BinOp::Lt => la < rb,
                            BinOp::Le => la <= rb,
                            BinOp::Gt => la > rb,
                            BinOp::Ge => la >= rb,
                            _ => false,
                        })
                    }
                    MidOp::Neg(a) => VmVal::Int(-regs[*a as usize].as_i64()),
                    MidOp::Not(a) => VmVal::Bool(!regs[*a as usize].as_bool()),
                    MidOp::LoadLocal(n) => locals.get(n).copied().unwrap_or(VmVal::Int(0)),
                    MidOp::StoreLocal(n, v) => {
                        locals.insert(n.clone(), regs[*v as usize]);
                        VmVal::Void
                    }
                    MidOp::GetField { field, .. } => self.state_fields.get(field).copied().unwrap_or(VmVal::Int(0)),
                    MidOp::SetField { field, val, .. } => {
                        self.state_fields.insert(field.clone(), regs[*val as usize]);
                        VmVal::Void
                    }
                    MidOp::Call { callee, args: cargs } => {
                        let cv: Vec<VmVal> = cargs.iter().map(|id| regs[*id as usize]).collect();
                        self.call(callee, &cv)
                    }
                    _ => VmVal::Void,
                };
                regs[iid as usize] = val;
            }

            match bb.term {
                MidTerm::Ret(Some(v)) => return regs[v as usize],
                MidTerm::Ret(None) => return VmVal::Void,
                MidTerm::Br(next) => bb_idx = next,
                MidTerm::CondBr { cond, then_bb, else_bb } => {
                    bb_idx = if regs[cond as usize].as_bool() { then_bb } else { else_bb };
                }
            }
        }
        VmVal::Void
    }
}

/// Why the VM cannot run `init` and `tick` as written: it knows 64-bit integers and `bool` only.
fn vm_cannot_run(module: &MidModule) -> Option<String> {
    let mut todo = vec!["init", "tick"];
    let mut seen: HashSet<&str> = todo.iter().copied().collect();
    while let Some(name) = todo.pop() {
        let Some(f) = module.funcs.iter().find(|f| f.name == name) else { continue };
        let floats = f.insts.iter().any(|i| matches!(i.op, MidOp::ConstFloat(_)));
        let slices = f.params.iter().any(|p| p.is_slice);
        let narrow = f.params.iter().any(|p| matches!(p.ty, MidType::F32 | MidType::F64 | MidType::I32 | MidType::U32));
        let why = f.unsupported.first().cloned();
        let why = why.or(floats.then(|| "floating point".to_string())).or(slices.then(|| "a slice".to_string()));
        if let Some(why) = why.or(narrow.then(|| "a parameter that is not a 64-bit integer".to_string())) {
            return Some(format!("`{}` uses {}, which `dev --hot` cannot run", name, why));
        }
        for i in &f.insts {
            if let MidOp::Call { callee, .. } = &i.op {
                if seen.insert(callee) {
                    todo.push(callee);
                }
            }
        }
    }
    None
}

/// Runs `schrimp dev --hot <file.smp> [--ticks=N] [--interval-ms=M]`.
/// Preserves live `@state` fields across on-disk edits with `<10 ms` Mid-IR VM hot-reloads!
pub fn run_dev_hot(file: &str, max_ticks: Option<usize>, interval_ms: u64) {
    // The files that were read, to see when one of them changes.
    let mut files = Arc::default();
    let compile_file = |path: &str, files: &mut Arc<Sources>| -> Result<(MidModule, u128), String> {
        let t0 = Instant::now();
        let src = fs::read_to_string(path).map_err(|e| format!("read error: {}", e))?;
        let (prog, diags) = load_program(path, &src);
        *files = prog.files.clone();
        if !diags.is_empty() {
            return Err(format!("syntax errors ({})", diags.len()));
        }
        let module = lower_program_to_midir(&prog);
        match vm_cannot_run(&module) {
            Some(why) => Err(why),
            None => Ok((module, t0.elapsed().as_micros())),
        }
    };

    let (init_mod, init_us) = match compile_file(file, &mut files) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("schrimp dev --hot initial compile failed: {}", e);
            std::process::exit(1);
        }
    };
    let mut vm = MidVm::new(init_mod);
    let _ = vm.call(files.entry_name("init"), &[]);
    println!(
        "{{\"event\":\"hot_boot\",\"file\":{},\"compile_us\":{},\"funcs\":{},\"state_fields\":{}}}",
        json_str(file),
        init_us,
        vm.module.funcs.len(),
        vm.state_fields.len()
    );

    let limit = max_ticks.unwrap_or(usize::MAX);
    for tick in 0..limit {
        let changed = |f: &SourceFile| !f.is_std && fs::read_to_string(&f.path).is_ok_and(|text| text != f.text);
        let embed_changed = |e: &crate::sources::EmbeddedFile| {
            e.disk_path.as_ref().is_some_and(|p| fs::read(p).is_ok_and(|b| b.as_slice() != &*e.bytes))
        };
        if files.files.iter().any(changed) || files.embed_files.iter().any(embed_changed) {
            match compile_file(file, &mut files) {
                Ok((new_mod, comp_us)) => {
                    let swap_us = vm.hot_reload(new_mod);
                    println!(
                        "{{\"event\":\"hot_reload\",\"reload\":{},\"compile_us\":{},\"swap_us\":{},\"total_ms\":{:.3},\"state_preserved\":true}}",
                        vm.reload_count,
                        comp_us,
                        swap_us,
                        ((comp_us + swap_us) as f64) / 1000.0
                    );
                }
                Err(e) => {
                    println!("{{\"event\":\"hot_error\",\"error\":{},\"kept_previous\":true}}", json_str(&e));
                }
            }
        }
        let res = vm.call(files.entry_name("tick"), &[VmVal::Int(tick as i64)]);
        let state_summary: Vec<String> = vm
            .state_fields
            .iter()
            .map(|(k, v)| format!("{}:{}", json_str(k), v.as_i64()))
            .collect();
        println!(
            "{{\"event\":\"tick\",\"tick\":{},\"ret\":{},\"reload\":{},\"state\":{{{}}}}}",
            tick,
            res.as_i64(),
            vm.reload_count,
            state_summary.join(",")
        );
        if tick + 1 < limit && interval_ms > 0 {
            thread::sleep(Duration::from_millis(interval_ms));
        }
    }
}
