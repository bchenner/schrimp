//! Declarations that no program can have: a name defined twice, a struct that stores something borrowed or
//! contains itself, a type parameter that nothing uses, a bound that does not exist.

use std::collections::{HashMap, HashSet};

use crate::abilities::{BOUNDS, Can};
use crate::ast::*;
use crate::span::{Applicability, Diagnostic, Span};

pub const DEFINED_TWICE: &str = "NAM009";
pub const CONTAINS_ITSELF: &str = "TYP011";
pub const UNUSED_PARAMETER: &str = "TYP012";

/// A struct or an enum: its fields, or the payloads of its variants.
struct Decl<'a> {
    what: &'static str,
    name: &'a str,
    tps: &'a [TypeParam],
    /// "field" or "variant", the name, the type and the place.
    parts: Vec<(&'static str, &'a str, &'a TypeExpr, Span)>,
}

fn decl(item: &Item) -> Option<Decl<'_>> {
    match item {
        Item::Struct(s) => {
            let rest = s.open_rest.iter().filter_map(|r| Some(("field", r.name.as_str(), r.val_ty.as_ref()?, r.span)));
            let parts = s.fields.iter().map(|f| ("field", f.name.as_str(), &f.ty, f.span)).chain(rest).collect();
            Some(Decl { what: "struct", name: &s.name, tps: &s.type_params, parts })
        }
        Item::Enum(e) => {
            let parts = e.variants.iter().filter_map(|v| Some(("variant", v.name.as_str(), v.payload.as_ref()?, v.span))).collect();
            Some(Decl { what: "enum", name: &e.name, tps: &e.type_params, parts })
        }
        _ => None,
    }
}

pub fn check_declarations(prog: &Program, diags: &mut Vec<Diagnostic>) {
    let decls: HashMap<&str, Decl> = prog.items.iter().filter_map(decl).map(|d| (d.name, d)).collect();
    let (mut types, mut values): (HashMap<&str, usize>, HashMap<&str, usize>) = (HashMap::new(), HashMap::new());
    for (i, item) in prog.items.iter().enumerate() {
        let mut found = Vec::new();
        let (names, name, span) = match item {
            Item::Fn(f) => (&mut values, f.sig.name.as_str(), f.sig.span),
            Item::Const(c) => (&mut values, c.name.as_str(), c.span),
            Item::Struct(s) => (&mut types, s.name.as_str(), s.span),
            Item::Enum(e) => (&mut types, e.name.as_str(), e.span),
            _ => continue,
        };
        if let Some(first) = names.insert(name, i) {
            let label = if first < prog.imported { "another one with this name is imported" } else { "rename one of them" };
            found.push(Diagnostic::error(DEFINED_TWICE, format!("`{}` is defined twice", name), span, label));
        }
        twice(item, &mut found);
        let tps: &[TypeParam] = match item {
            Item::Fn(f) => &f.sig.type_params,
            Item::Struct(s) => &s.type_params,
            Item::Enum(e) => &e.type_params,
            _ => &[],
        };
        for (tp, b) in tps.iter().flat_map(|t| t.bounds.iter().map(move |b| (t, b))) {
            if Can::of_bound(b).is_none() {
                let label = format!("the bounds are {}", BOUNDS);
                found.push(Diagnostic::error("NAM005", format!("undefined type bound `{}`", b), tp.span, label));
            }
        }
        if let Some(d) = decl(item) {
            check_parts(&d, &decls, &mut found);
        }
        if i < prog.imported {
            // The span is an offset in the other file: show the import instead.
            let by_name = prog.uses.iter().find(|u| u.names.iter().any(|n| n == name));
            let at = by_name.or(prog.uses.first()).map_or(Span::new(0, 0), |u| u.span);
            for d in &mut found {
                *d = Diagnostic::error(&d.code, format!("in imported `{}`: {}", name, d.message), at, "run `smp check` on the imported file");
            }
        }
        diags.append(&mut found);
    }
}

/// Parameters, fields, variants and type parameters with the same name.
fn twice(item: &Item, diags: &mut Vec<Diagnostic>) {
    let mut names = |what: &str, list: Vec<(&str, Span)>| {
        let mut seen = HashSet::new();
        for (n, span) in list {
            if n != "_" && !seen.insert(n) {
                diags.push(Diagnostic::error(DEFINED_TWICE, format!("{} `{}` is defined twice", what, n), span, "rename one of them"));
            }
        }
    };
    let of_tps = |tps: &'_ [TypeParam]| tps.iter().map(|t| (t.name.clone(), t.span)).collect::<Vec<_>>();
    let tps = match item {
        Item::Fn(f) => {
            names("parameter", f.sig.params.iter().map(|p| (p.name.as_str(), p.span)).collect());
            of_tps(&f.sig.type_params)
        }
        Item::Struct(s) => {
            names("field", s.fields.iter().map(|f| (f.name.as_str(), f.span)).collect());
            of_tps(&s.type_params)
        }
        Item::Enum(e) => {
            names("variant", e.variants.iter().map(|v| (v.name.as_str(), v.span)).collect());
            of_tps(&e.type_params)
        }
        _ => return,
    };
    names("type parameter", tps.iter().map(|(n, s)| (n.as_str(), *s)).collect());
}

fn check_parts(d: &Decl, decls: &HashMap<&str, Decl>, diags: &mut Vec<Diagnostic>) {
    for (what, name, ty, span) in &d.parts {
        let Some((part, kind, hint)) = not_storable(ty, decls) else { continue };
        let msg = format!("{} `{}` {} `{}` cannot store {} `{}`", d.what, d.name, what, name, kind, part);
        let mut report = Diagnostic::error("OWN004", msg, *span, hint);
        if let (TypeExpr::Slice(t), "field") = (ty, *what) {
            let owned = format!("{}: Vec[{}]", name, t.format());
            report = report.with_suggestion("replace borrowed slice with owned Vec", Applicability::MaybeIncorrect, *span, owned);
        }
        diags.push(report);
    }
    if let Some((what, name, ty, span)) = d.parts.iter().find(|(_, _, ty, _)| holds(ty, d.name, decls, &mut HashSet::new())) {
        let msg = format!("{} `{}` contains itself: {} `{}` holds a `{}`", d.what, d.name, what, name, ty.format());
        let hint = "its size would have no end: keep the inner one in a `Vec`, or an `Id` of an `Arena`";
        diags.push(Diagnostic::error(CONTAINS_ITSELF, msg, *span, hint));
    }
    for tp in d.tps {
        if !d.parts.iter().any(|(_, _, ty, _)| mentions(ty, &tp.name, d.name)) {
            let msg = format!("type parameter `{}` of {} `{}` is not used by any field", tp.name, d.what, d.name);
            diags.push(Diagnostic::error(UNUSED_PARAMETER, msg, tp.span, "remove it"));
        }
    }
}

/// The part of a type that a struct or enum cannot store, what that is, and what to do instead.
fn not_storable(ty: &TypeExpr, decls: &HashMap<&str, Decl>) -> Option<(String, &'static str, &'static str)> {
    let (kind, hint) = match ty {
        TypeExpr::Void => return None,
        TypeExpr::Option(t) | TypeExpr::Array(t, _) => return not_storable(t, decls),
        TypeExpr::Result(t, e) => return not_storable(t, decls).or_else(|| not_storable(e, decls)),
        TypeExpr::Slice(_) => {
            ("borrowed view/slice", "borrows are second-class: use an owned `Vec[T]`, or a handle `Id[T]` of an `Arena[T]`/`DenseArena[T]`")
        }
        TypeExpr::Named(n, args) => match n.as_str() {
            n if decls.contains_key(n) => return args.iter().find_map(|a| not_storable(a, decls)),
            "View" | "StridedView" | "StridedView1" | "StridedView2" | "ViewMut" | "ViewPair" => {
                ("borrowed view/slice", "borrows are second-class: use an owned `Vec[T]`, or a handle `Id[T]` of an `Arena[T]`/`DenseArena[T]`")
            }
            "SmpScopeHandle" | "SmpCpuScope" | "Task" | "GpuGraph" | "GpuGraphBuilder" => {
                ("a running job", "join it in the function that started it, and store what it gives")
            }
            "Fs" | "Net" | "Gpu" | "CpuPool" | "Clock" | "Rng" | "Io" => {
                ("a capability", "pass it as a `cap` parameter to the function that uses it")
            }
            _ => return args.iter().find_map(|a| not_storable(a, decls)),
        },
    };
    Some((ty.format(), kind, hint))
}

/// Whether a value of type `ty` has a `target` inside, not behind a `Vec` or the like.
fn holds(ty: &TypeExpr, target: &str, decls: &HashMap<&str, Decl>, seen: &mut HashSet<String>) -> bool {
    match ty {
        TypeExpr::Void | TypeExpr::Slice(_) => false,
        TypeExpr::Option(t) | TypeExpr::Array(t, _) => holds(t, target, decls, seen),
        TypeExpr::Result(t, e) => holds(t, target, decls, seen) || holds(e, target, decls, seen),
        TypeExpr::Named(n, _) if n == target => true,
        TypeExpr::Named(n, args) => match decls.get(n.as_str()) {
            Some(d) => {
                // A type parameter that grows in every round would never end.
                if seen.len() > 200 || !seen.insert(ty.format()) {
                    return false;
                }
                let map: HashMap<&str, &TypeExpr> = d.tps.iter().map(|t| t.name.as_str()).zip(args).collect();
                d.parts.iter().any(|(_, _, p, _)| holds(&with(p, &map), target, decls, seen))
            }
            None => matches!(n.as_str(), "Option" | "Result" | "Signal") && args.iter().any(|a| holds(a, target, decls, seen)),
        },
    }
}

fn with(ty: &TypeExpr, map: &HashMap<&str, &TypeExpr>) -> TypeExpr {
    let go = |t: &TypeExpr| Box::new(with(t, map));
    match ty {
        TypeExpr::Void => TypeExpr::Void,
        TypeExpr::Slice(t) => TypeExpr::Slice(go(t)),
        TypeExpr::Array(t, n) => TypeExpr::Array(go(t), n.clone()),
        TypeExpr::Option(t) => TypeExpr::Option(go(t)),
        TypeExpr::Result(t, e) => TypeExpr::Result(go(t), go(e)),
        TypeExpr::Named(n, args) => match map.get(n.as_str()) {
            Some(t) => (*t).clone(),
            None => TypeExpr::Named(n.clone(), args.iter().map(|a| with(a, map)).collect()),
        },
    }
}

/// Whether the type uses `tp`. A use as an argument of the type `own` itself does not count.
fn mentions(ty: &TypeExpr, tp: &str, own: &str) -> bool {
    match ty {
        TypeExpr::Void => false,
        TypeExpr::Slice(t) | TypeExpr::Array(t, _) | TypeExpr::Option(t) => mentions(t, tp, own),
        TypeExpr::Result(t, e) => mentions(t, tp, own) || mentions(e, tp, own),
        TypeExpr::Named(n, args) => n == tp || (n != own && args.iter().any(|a| mentions(a, tp, own))),
    }
}
