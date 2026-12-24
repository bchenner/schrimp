//! What a `pub fn` can take from a caller in another language and give back, and the wrappers that make it
//! natural there.
//!
//! A number goes by value and a slice as pointer and length. An array or a struct (a *small value*) lies in
//! memory of the caller, with the layout of C, and a pointer to it goes across; for a result that pointer is
//! the first parameter. None goes by value: what `extern "C"` does with a struct on wasm32 depends on the
//! version of rustc, and an array has no such form in C.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::codegen_rust::{is_scalar_type, py_ctype};

/// What a small value is made of.
enum Parts {
    Number(String),
    Array(TypeExpr, usize),
    Fields(Vec<(String, TypeExpr)>),
}

/// Words of C and C++ that are free in Schrimp.
const C_WORDS: &str = "alignas alignof and asm auto case catch char class compl constexpr default delete double explicit export float \
    friend goto inline int long mutable namespace new noexcept not nullptr operator or private protected public register restrict \
    short signed sizeof switch template this thread_local throw typedef typeid typename union unsigned using void volatile xor";

pub struct Boundary<'a> {
    prog: &'a Program,
    structs: HashMap<&'a str, &'a StructDecl>,
    /// What a wrapper calls a struct, if not by the name it has in the merged program.
    shown: HashMap<&'a str, String>,
}

impl<'a> Boundary<'a> {
    pub fn new(prog: &'a Program) -> Self {
        let decls = || prog.items.iter().filter_map(|i| if let Item::Struct(s) = i { Some(s) } else { None });
        let plain = |s: &StructDecl| prog.files.plain(&s.name).into_owned();
        // Two files can each have a `Pair`: the first one gets the name.
        let mut taken: HashSet<String> = ["Vec2", "Vec3", "Vec4"].map(String::from).into();
        taken.extend(decls().filter(|s| plain(s) == s.name).map(|s| s.name.clone()));
        let shown = decls().filter(|s| plain(s) != s.name && taken.insert(plain(s))).map(|s| (s.name.as_str(), plain(s))).collect();
        Boundary { prog, structs: decls().map(|s| (s.name.as_str(), s)).collect(), shown }
    }

    fn candidates(&self) -> impl Iterator<Item = &'a FnSig> {
        let prog: &'a Program = self.prog;
        prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(&f.sig) } else { None }).filter(|s| {
            s.is_pub && !s.is_gpu && s.name != "main" && !s.attrs.iter().any(|a| a.name == "lemma")
        })
    }

    /// The functions that a library exports.
    pub fn exports(&self) -> Vec<&'a FnSig> {
        self.candidates().filter(|s| self.why_not(s).is_none()).collect()
    }

    /// The `pub fn`s that get no C or wasm export, each with the reason, so a build can say so.
    pub fn left_out(&self) -> Vec<(String, String)> {
        self.candidates().filter_map(|s| Some((self.name(&s.name), self.prog.files.show(&self.why_not(s)?).into_owned()))).collect()
    }

    pub fn name(&self, name: &str) -> String {
        self.prog.files.plain(name).into_owned()
    }

    fn why_not(&self, sig: &FnSig) -> Option<String> {
        if !sig.type_params.is_empty() {
            return Some("it is generic".to_string());
        }
        let bad = |p: &Param| match &p.ty {
            t if is_scalar_type(t) && matches!(p.mode, ParamMode::Mut | ParamMode::Out) => {
                Some(format!("a `{}` number does not cross the boundary: return the new value", p.mode.as_kw()))
            }
            TypeExpr::Slice(of) if is_scalar_type(of) => None,
            TypeExpr::Slice(_) => Some("a slice crosses only with numbers or bool in it".to_string()),
            t => self.crosses(t).err(),
        };
        if let Some((p, why)) = sig.params.iter().filter(|p| p.mode != ParamMode::Cap).find_map(|p| Some((p, bad(p)?))) {
            return Some(format!("parameter `{}` has type `{}`; {}", p.name, p.ty.format(), why));
        }
        let why = match &sig.ret {
            TypeExpr::Void => return None,
            t => self.crosses(t).err()?,
        };
        Some(format!("it returns `{}`; {}", sig.ret.format(), why))
    }

    /// Why the type is neither a number nor a small value, in words for the author of the program.
    fn crosses(&self, ty: &TypeExpr) -> Result<(), String> {
        match self.parts(ty)? {
            Parts::Number(_) => Ok(()),
            Parts::Array(of, _) => self.crosses(&of),
            Parts::Fields(fields) => fields.iter().try_for_each(|(f, t)| {
                self.crosses(t).map_err(|why| match why.strip_prefix("its field `") {
                    Some(inner) => format!("its field `{}.{}", f, inner),
                    None => format!("its field `{}` has type `{}`; {}", f, t.format(), why),
                })
            }),
        }
    }

    fn parts(&self, ty: &TypeExpr) -> Result<Parts, String> {
        let no = |why: String| Err(why);
        match ty {
            t if is_scalar_type(t) => Ok(Parts::Number(t.format())),
            TypeExpr::Array(of, n) => match n.number() {
                Some(n) if n > 0 => Ok(Parts::Array((**of).clone(), n)),
                _ => no("an empty array does not cross the boundary".to_string()),
            },
            TypeExpr::Slice(_) => no("a slice crosses only as a parameter: write into a `mut out: []T`".to_string()),
            TypeExpr::Option(_) | TypeExpr::Result(..) => {
                no("an optional value and a result do not cross the boundary: use a struct with a `bool` that says whether there is a value".to_string())
            }
            TypeExpr::Named(n, args) if n == "Vec" => {
                let of = args.first().filter(|t| is_scalar_type(t)).map_or("T".to_string(), TypeExpr::format);
                no(format!("a `Vec` does not cross the boundary: use a `[]{0}`, for a result a `mut out: []{0}` parameter", of))
            }
            TypeExpr::Named(n, _) => match self.structs.get(n.as_str()) {
                Some(s) if !s.is_pub => no(format!("only a `pub` struct crosses the boundary, and `{}` is not", n)),
                Some(s) if !s.type_params.is_empty() => no(format!("`{}` has type parameters, and only a struct without them crosses the boundary", n)),
                Some(s) if s.open_rest.is_some() => no(format!("`{}` is an open record, which does not cross the boundary", n)),
                Some(s) if s.attrs.iter().any(|a| a.name == "linear") => no(format!("`{}` is `@linear`, and nothing outside keeps that promise", n)),
                Some(s) if s.fields.is_empty() => no(format!("`{}` has no fields", n)),
                Some(s) => Ok(Parts::Fields(s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())),
                None => match n.strip_prefix("Vec").filter(|k| matches!(*k, "2" | "3" | "4")) {
                    Some(k) => {
                        let f32 = TypeExpr::Named("f32".to_string(), Vec::new());
                        Ok(Parts::Fields("xyzw".chars().take(k.parse().unwrap_or(0)).map(|c| (c.to_string(), f32.clone())).collect()))
                    }
                    None if n == "str" => no("text does not cross the boundary: use its bytes, `[]u8`".to_string()),
                    None if self.prog.items.iter().any(|i| matches!(i, Item::Enum(e) if e.name == *n)) => {
                        no("an enum does not cross the boundary: use a number".to_string())
                    }
                    None => match simd_type(n).and_then(|v| v.split_once('x')) {
                        Some((lane, count)) if !lane.starts_with('M') => {
                            no(format!("a SIMD vector does not cross the boundary: use `[{}; {}]`", lane.to_ascii_lowercase(), count))
                        }
                        _ => no("only numbers, bool, `Vec2` to `Vec4`, and arrays and `pub` structs of them cross the boundary, and slices of numbers or bool as parameters".to_string()),
                    },
                },
            },
            TypeExpr::Void => no("nothing is not a value".to_string()),
        }
    }

    fn known(&self, ty: &TypeExpr) -> Parts {
        self.parts(ty).expect("only types that cross the boundary get here")
    }

    /// Whether the value goes through memory of the caller, and is not a slice.
    pub fn is_small_value(&self, ty: &TypeExpr) -> bool {
        !is_scalar_type(ty) && !matches!(ty, TypeExpr::Slice(_) | TypeExpr::Void)
    }

    pub fn has_small_values(&self, sig: &FnSig) -> bool {
        self.is_small_value(&sig.ret) || taken(sig).any(|p| self.is_small_value(&p.ty))
    }

    /// The structs of the program in the signatures of the exports, those that others are made of first.
    fn structs_used(&self) -> Vec<String> {
        fn visit(b: &Boundary<'_>, ty: &TypeExpr, out: &mut Vec<String>) {
            match b.known(ty) {
                Parts::Number(_) => {}
                Parts::Array(of, _) => visit(b, &of, out),
                Parts::Fields(fields) => {
                    fields.iter().for_each(|(_, t)| visit(b, t, out));
                    if !out.contains(&ty.format()) {
                        out.push(ty.format());
                    }
                }
            }
        }
        let mut out = Vec::new();
        for sig in self.exports() {
            taken(sig).map(|p| &p.ty).chain([&sig.ret]).filter(|t| self.is_small_value(t)).for_each(|t| visit(self, t, &mut out));
        }
        out
    }

    fn fields(&self, name: &str) -> Vec<(String, TypeExpr)> {
        match self.known(&TypeExpr::Named(name.to_string(), Vec::new())) {
            Parts::Fields(fields) => fields,
            _ => Vec::new(),
        }
    }

    fn struct_name<'n>(&'n self, name: &'n str) -> &'n str {
        self.shown.get(name).map_or(name, |s| s)
    }

    /// The type as the wrappers call it, and as a reader of the program knows it.
    fn text(&self, ty: &TypeExpr) -> String {
        match ty {
            TypeExpr::Named(n, _) => self.struct_name(n).to_string(),
            TypeExpr::Array(of, n) => format!("[{}; {}]", self.text(of), n.format()),
            TypeExpr::Slice(of) => format!("[]{}", self.text(of)),
            t => t.format(),
        }
    }

    fn signature(&self, sig: &FnSig) -> String {
        let mode = |p: &Param| if p.mode == ParamMode::Read { String::new() } else { format!("{} ", p.mode.as_kw()) };
        let params: Vec<String> = taken(sig).map(|p| format!("{}{}: {}", mode(p), p.name, self.text(&p.ty))).collect();
        let ret = if sig.ret == TypeExpr::Void { String::new() } else { format!(" {}", self.text(&sig.ret)) };
        format!("{}({}){}", self.name(&sig.name), params.join(", "), ret)
    }

    // --- Rust ---

    /// The type in `mod smp_ffi`. In the `raw` form every bit pattern is a value: a `bool` is a byte.
    pub fn rust_type(&self, ty: &TypeExpr, raw: bool) -> String {
        match self.known(ty) {
            Parts::Number(n) if n == "bool" && raw => "u8".to_string(),
            Parts::Number(n) => n,
            Parts::Array(of, n) => format!("[{}; {}]", self.rust_type(&of, raw), n),
            Parts::Fields(_) if raw && self.has_bool(ty) => format!("C_{}", ty.format()),
            Parts::Fields(_) if self.structs.contains_key(ty.format().as_str()) => format!("smp_user::{}", ty.format()),
            Parts::Fields(_) => ty.format(),
        }
    }

    pub fn has_bool(&self, ty: &TypeExpr) -> bool {
        match self.known(ty) {
            Parts::Number(n) => n == "bool",
            Parts::Array(of, _) => self.has_bool(&of),
            Parts::Fields(fields) => fields.iter().any(|(_, t)| self.has_bool(t)),
        }
    }

    /// The raw forms of the structs with a `bool` in them.
    pub fn raw_structs(&self) -> Vec<String> {
        let named = |n: &String| TypeExpr::Named(n.clone(), Vec::new());
        let raw = |n: String| {
            let fields: Vec<String> = self.fields(&n).iter().map(|(f, t)| format!("{}: {}", f, self.rust_type(t, true))).collect();
            format!("#[repr(C)] struct C_{} {{ {} }}", n, fields.join(", "))
        };
        self.structs_used().into_iter().filter(|n| self.has_bool(&named(n))).map(raw).collect()
    }

    /// Rust code that does `each` with every byte of `place` that is a `bool`.
    pub fn for_each_bool(&self, ty: &TypeExpr, place: &str, each: &impl Fn(&str) -> String) -> String {
        match self.known(ty) {
            _ if !self.has_bool(ty) => String::new(),
            Parts::Number(_) => each(place),
            Parts::Array(of, n) => {
                let i = format!("i{}", place.matches('[').count());
                format!("for {} in 0..{} {{ {}}} ", i, n, self.for_each_bool(&of, &format!("{}[{}]", place, i), each))
            }
            Parts::Fields(fields) => fields.iter().map(|(f, t)| self.for_each_bool(t, &format!("{}.{}", place, f), each)).collect(),
        }
    }

    // --- JavaScript ---

    /// Size and alignment in the memory of a wasm module.
    fn layout(&self, ty: &TypeExpr) -> (usize, usize) {
        match self.known(ty) {
            Parts::Number(n) => {
                let size = match n.as_str() {
                    "u8" | "i8" | "bool" => 1,
                    "u16" | "i16" => 2,
                    "u64" | "i64" | "f64" => 8,
                    _ => 4,
                };
                (size, size)
            }
            Parts::Array(of, n) => {
                let (size, align) = self.layout(&of);
                (size * n, align)
            }
            Parts::Fields(fields) => {
                let align = fields.iter().map(|(_, t)| self.layout(t).1).max().unwrap_or(1);
                (self.offsets(&fields).1.next_multiple_of(align), align)
            }
        }
    }

    /// Where each field starts, and where the last one ends.
    fn offsets(&self, fields: &[(String, TypeExpr)]) -> (Vec<usize>, usize) {
        let mut end = 0usize;
        let starts = fields.iter().map(|(_, t)| {
            let (size, align) = self.layout(t);
            let start = end.next_multiple_of(align);
            end = start + size;
            start
        });
        (starts.collect(), end)
    }

    /// An expression with the value at `base + off`.
    fn js_read(&self, ty: &TypeExpr, base: &str, off: usize) -> String {
        let at = js_at(base, off);
        match self.known(ty) {
            Parts::Number(n) if n == "bool" => format!("d.getUint8({}) !== 0", at),
            Parts::Number(n) => format!("d.get{}({}, true)", js_view(&n), at),
            Parts::Array(of, n) => match self.known(&of) {
                Parts::Number(t) if t != "bool" => format!("new {}Array(d.buffer, {}, {}).slice()", js_view(&t), at, n),
                _ => {
                    let i = js_index(base);
                    let one = self.js_read(&of, &format!("{} + {} * {}", at, i, self.layout(&of).0), 0);
                    format!("Array.from({{ length: {} }}, (_, {}) => ({}))", n, i, one)
                }
            },
            Parts::Fields(fields) => {
                let starts = self.offsets(&fields).0;
                let fields: Vec<String> = fields.iter().zip(starts).map(|((f, t), s)| format!("{}: {}", f, self.js_read(t, base, off + s))).collect();
                format!("{{ {} }}", fields.join(", "))
            }
        }
    }

    /// Statements that put the value `v` at `base + off`. `name` is what the author of the program calls it.
    fn js_write(&self, ty: &TypeExpr, v: &str, name: &str, base: &str, off: usize) -> String {
        let at = js_at(base, off);
        match self.known(ty) {
            Parts::Number(n) if n == "bool" => format!("d.setUint8({}, have({}, '{}') ? 1 : 0);", at, v, name),
            Parts::Number(n) => format!("d.set{}({}, have({}, '{}'), true);", js_view(&n), at, v, name),
            Parts::Array(of, n) => {
                let list = format!("list({}, {}, '{}')", v, n, name);
                match self.known(&of) {
                    Parts::Number(t) if t != "bool" => format!("new {}Array(d.buffer, {}, {}).set({});", js_view(&t), at, n, list),
                    _ => {
                        let i = js_index(base);
                        let one = self.js_write(&of, &format!("{}[{}]", v, i), &format!("{}[]", name), &format!("{} + {} * {}", at, i, self.layout(&of).0), 0);
                        format!("{}; for (let {1} = 0; {1} < {2}; {1}++) {{ {3} }}", list, i, n, one)
                    }
                }
            }
            Parts::Fields(fields) => {
                let starts = self.offsets(&fields).0;
                let fields = fields.iter().zip(starts);
                fields.map(|((f, t), s)| self.js_write(t, &format!("{}.{}", v, f), &format!("{}.{}", name, f), base, off + s)).collect::<Vec<_>>().join(" ")
            }
        }
    }

    /// What the loader needs before the first function, and the functions themselves.
    pub fn js(&self) -> (String, String) {
        let exports = self.exports();
        let mut functions = String::new();
        let mut room = 0;
        for sig in &exports {
            let name = self.name(&sig.name);
            if !self.has_small_values(sig) {
                functions.push_str(&format!("    {}: e.{},\n", name, name));
                continue;
            }
            let (mut params, mut args) = (Vec::new(), Vec::new());
            let (mut before, mut after) = (Vec::new(), Vec::new());
            let mut end = 0usize;
            let mut place = |ty: &TypeExpr| {
                let start = end.next_multiple_of(8);
                end = start + self.layout(ty).0;
                start
            };
            if self.is_small_value(&sig.ret) {
                args.push(js_at("at", place(&sig.ret)));
            }
            for (i, p) in taken(sig).enumerate() {
                let a = format!("a{}", i);
                if self.is_small_value(&p.ty) {
                    let start = place(&p.ty);
                    args.push(js_at("at", start));
                    before.push(self.js_write(&p.ty, &a, &p.name, "at", start));
                    if matches!(p.mode, ParamMode::Mut | ParamMode::Out) {
                        after.push(format!("back({}, {});", a, self.js_read(&p.ty, "at", start)));
                    }
                } else {
                    args.push(a.clone());
                    if matches!(p.ty, TypeExpr::Slice(_)) {
                        args.push(format!("{}_len", a));
                        params.push(a.clone());
                        params.push(format!("{}_len", a));
                        continue;
                    }
                }
                params.push(a);
            }
            let call = format!("e.{}({})", name, args.join(", "));
            let (call, ret) = match &sig.ret {
                TypeExpr::Void => (format!("{};", call), None),
                t if self.is_small_value(t) => (format!("{};", call), Some(self.js_read(t, "at", 0))),
                // wasm gives a signed number for each of these.
                t => (format!("const r = {};", call), Some(match t.format().as_str() {
                    "u32" | "usize" => "r >>> 0".to_string(),
                    "u64" => "BigInt.asUintN(64, r)".to_string(),
                    "bool" => "r !== 0".to_string(),
                    _ => "r".to_string(),
                })),
            };
            let mut lines = vec!["fresh();".to_string()];
            lines.append(&mut before);
            lines.push(call);
            lines.push("fresh();".to_string());
            lines.append(&mut after);
            lines.extend(ret.map(|r| format!("return {};", r)));
            functions.push_str(&format!("    // {}\n    {}({}) {{\n", self.signature(sig), name, params.join(", ")));
            lines.iter().for_each(|l| functions.push_str(&format!("      {}\n", l)));
            functions.push_str("    },\n");
            room = room.max(end);
        }
        if room == 0 {
            return (String::new(), functions);
        }
        let types: String = self.structs_used().iter().map(|n| format!("  // {}\n", self.struct_text(n))).collect();
        (types + &JS_SMALL_VALUES.replace("%ROOM%", &(room + 7).to_string()), functions)
    }

    fn struct_text(&self, name: &str) -> String {
        let fields: Vec<String> = self.fields(name).iter().map(|(f, t)| format!("{}: {}", f, self.text(t))).collect();
        format!("{} {{ {} }}", self.struct_name(name), fields.join(", "))
    }

    // --- Python ---

    fn py_type(&self, ty: &TypeExpr) -> String {
        match self.known(ty) {
            Parts::Number(_) => py_ctype(ty).map_or(String::new(), |(c, _)| c),
            Parts::Array(of, n) => format!("({} * {})", self.py_type(&of), n),
            Parts::Fields(_) => self.struct_name(&ty.format()).to_string(),
        }
    }

    /// One typed ctypes function per export, for a file that has loaded `_lib`.
    pub fn python(&self) -> String {
        let mut s = String::new();
        for n in self.structs_used() {
            let fields: Vec<String> = self.fields(&n).iter().map(|(f, t)| format!("({:?}, {})", f, self.py_type(t))).collect();
            s.push_str(&format!("class {}(ctypes.Structure):\n    \"\"\"{}\"\"\"\n    _fields_ = [{}]\n\n", self.struct_name(&n), self.struct_text(&n), fields.join(", ")));
        }
        let exports = self.exports();
        if exports.iter().any(|sig| self.has_small_values(sig)) {
            s.push_str(PY_SMALL_VALUES);
        }
        for sig in exports {
            let name = self.name(&sig.name);
            let small = |t: &TypeExpr| format!("ctypes.POINTER({})", self.py_type(t));
            let (mut argtypes, mut params, mut args) = (Vec::new(), Vec::new(), Vec::new());
            let returns_small = self.is_small_value(&sig.ret);
            if returns_small {
                argtypes.push(small(&sig.ret));
                args.push("ctypes.byref(out)".to_string());
            }
            for (i, p) in taken(sig).enumerate() {
                let a = format!("a{}", i);
                if self.is_small_value(&p.ty) {
                    argtypes.push(small(&p.ty));
                    // A copy of a `mut` value would keep what the function wrote.
                    let own = matches!(p.mode, ParamMode::Mut | ParamMode::Out);
                    args.push(if own { format!("ctypes.byref({})", a) } else { format!("ctypes.byref(_small({}, {}))", self.py_type(&p.ty), a) });
                } else {
                    argtypes.extend(py_ctype(&p.ty).map(|(c, _)| c));
                    args.push(a.clone());
                    if matches!(p.ty, TypeExpr::Slice(_)) {
                        argtypes.push("ctypes.c_size_t".to_string());
                        args.push(format!("{}_len", a));
                        params.push(a.clone());
                        params.push(format!("{}_len", a));
                        continue;
                    }
                }
                params.push(a);
            }
            let restype = py_ctype(&sig.ret).filter(|_| !returns_small).map_or("None".to_string(), |(c, _)| c);
            s.push_str(&format!("_lib.{0}.argtypes = [{1}]\n_lib.{0}.restype = {2}\n", name, argtypes.join(", "), restype));
            if !self.has_small_values(sig) {
                s.push_str(&format!("{0} = _lib.{0}\n\n", name));
                continue;
            }
            s.push_str(&format!("def {}({}):\n    \"\"\"{}\"\"\"\n", name, params.join(", "), self.signature(sig)));
            let call = format!("_lib.{}({})", name, args.join(", "));
            if returns_small {
                s.push_str(&format!("    out = {}()\n    {}\n    return out\n\n", self.py_type(&sig.ret), call));
            } else {
                s.push_str(&format!("    return {}\n\n", call));
            }
        }
        s
    }

    // --- C ---

    /// `ty name;` as C writes it: the lengths of an array stand behind the name.
    fn c_decl(&self, ty: &TypeExpr, name: &str) -> String {
        match self.known(ty) {
            Parts::Array(of, n) => self.c_decl(&of, &format!("{}[{}]", name, n)),
            Parts::Number(n) => format!("{} {}", c_number(&n), name),
            Parts::Fields(_) => format!("{} {}", c_name(self.struct_name(&ty.format())), name),
        }
    }

    /// The declarations of the exports, for C and C++.
    pub fn c_header(&self, stem: &str) -> String {
        let mut s = C_HEAD.replace("%STEM%", stem);
        for n in self.structs_used() {
            let fields: String = self.fields(&n).iter().map(|(f, t)| format!("{}; ", self.c_decl(t, &c_name(f)))).collect();
            s.push_str(&format!("typedef struct {0} {{ {1}}} {0};\n", c_name(self.struct_name(&n)), fields));
        }
        s.push('\n');
        for sig in self.exports() {
            let pointer = |ty: &TypeExpr, name: &str| if matches!(ty, TypeExpr::Array(..)) { self.c_decl(ty, name) } else { self.c_decl(ty, &format!("*{}", name)) };
            let mut params = Vec::new();
            if self.is_small_value(&sig.ret) {
                params.push(pointer(&sig.ret, "ret"));
            }
            for p in taken(sig) {
                let name = c_name(&p.name);
                let read_only = if matches!(p.mode, ParamMode::Mut | ParamMode::Out) { "" } else { "const " };
                match &p.ty {
                    TypeExpr::Slice(of) => params.push(format!("{}{} *{}, size_t {}__len", read_only, c_number(&of.format()), name, p.name)),
                    t if self.is_small_value(t) => params.push(format!("{}{}", read_only, pointer(t, &name))),
                    t => params.push(self.c_decl(t, &name)),
                }
            }
            let ret = match &sig.ret {
                t if *t == TypeExpr::Void || self.is_small_value(t) => "void",
                t => c_number(&t.format()),
            };
            let name = self.name(&sig.name);
            let no_name = if c_name(&name) == name { "" } else { "// A word of C or C++, so only a loader such as dlsym can find it: " };
            let params = if params.is_empty() { "void".to_string() } else { params.join(", ") };
            s.push_str(&format!("{}{} {}({}); // {}\n", no_name, ret, name, params, self.signature(sig)));
        }
        s + "\n#ifdef __cplusplus\n}\n#endif\n"
    }
}

/// The parameters that the caller passes. A capability is made on this side.
fn taken(sig: &FnSig) -> impl Iterator<Item = &Param> {
    sig.params.iter().filter(|p| p.mode != ParamMode::Cap)
}

fn js_at(base: &str, off: usize) -> String {
    if off == 0 { base.to_string() } else { format!("{} + {}", base, off) }
}

/// A loop in a loop needs another variable.
fn js_index(base: &str) -> String {
    format!("i{}", base.matches('*').count())
}

/// The `DataView` methods and the typed array of a number.
fn js_view(number: &str) -> &'static str {
    match number {
        "u8" | "bool" => "Uint8",
        "i8" => "Int8",
        "u16" => "Uint16",
        "i16" => "Int16",
        "i32" | "isize" => "Int32",
        "u64" => "BigUint64",
        "i64" => "BigInt64",
        "f32" => "Float32",
        "f64" => "Float64",
        _ => "Uint32",
    }
}

fn c_number(number: &str) -> &'static str {
    match number {
        "bool" => "bool",
        "u8" => "uint8_t",
        "i8" => "int8_t",
        "u16" => "uint16_t",
        "i16" => "int16_t",
        "u32" => "uint32_t",
        "i32" => "int32_t",
        "u64" => "uint64_t",
        "i64" => "int64_t",
        "isize" => "ptrdiff_t",
        "f32" => "float",
        "f64" => "double",
        _ => "size_t",
    }
}

fn c_name(name: &str) -> String {
    if C_WORDS.split_whitespace().any(|w| w == name) { format!("{}_", name) } else { name.to_string() }
}

const JS_SMALL_VALUES: &str = r#"  // Arrays and structs lie here while a function runs. No two calls overlap: wasm never calls back.
  const at = ((e.schrimp_alloc(%ROOM%) + 7) & -8) >>> 0;
  let d = new DataView(e.memory.buffer);
  // Memory that grew is another buffer.
  const fresh = () => { if (d.buffer !== e.memory.buffer) d = new DataView(e.memory.buffer); };
  const have = (x, name) => { if (x === undefined || x === null) throw new TypeError(`${name} is missing`); return x; };
  const list = (xs, n, name) => { if (xs?.length !== n) throw new TypeError(`${name} needs ${n} elements`); return xs; };
  // What a function wrote into a `mut` value goes into the object of the caller.
  const back = (to, from) => { for (const k in from) if (typeof from[k] === 'object') back(to[k], from[k]); else to[k] = from[k]; };
"#;

const PY_SMALL_VALUES: &str = r#"def _small(ty, x):
    # A list or tuple for an array, a dict or any object with the fields for a struct, or the ctypes value itself.
    if isinstance(x, ty):
        return x
    if issubclass(ty, ctypes.Structure):
        get = x.__getitem__ if isinstance(x, dict) else lambda f: getattr(x, f)
        return ty(*(_small(t, get(f)) for f, t in ty._fields_))
    if issubclass(ty, ctypes.Array):
        x = list(x)
        if len(x) != ty._length_:
            raise ValueError(f"expected {ty._length_} elements, got {len(x)}")
        return ty(*(_small(ty._type_, v) for v in x))
    return x

"#;

const C_HEAD: &str = r#"// Generated by Schrimp (--target=cdylib): the functions of lib%STEM%.
//
// A slice is a pointer and a length. An array and a struct are passed as a pointer, and a result of such a
// type is written to `ret`, which the caller owns. The program stops if a pointer is null or misaligned, or
// if a place that is written (`ret`, and every pointer without `const`) overlaps another argument.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

void *schrimp_alloc(size_t len);
void schrimp_free(void *ptr, size_t len);

"#;
