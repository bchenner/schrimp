//! What a value of a type can do besides being passed around: be compared, ordered, copied, printed, be a key.
//!
//! In Rust these are traits, and a missing one is an error in generated code. Here each is a [`Can`]: the bounds
//! of a type parameter give some (`[T: Ord]`), and the rows in `builtins.rs` ask for some (`fn sort[T: Sort]()`).

use crate::builtins;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Can {
    /// `==`
    Eq,
    /// `<`
    Order,
    /// Every two values have an order. A float has none next to `NaN`.
    Sort,
    Hash,
    /// `+ - * / %` and `<`
    Num,
    /// Copies by itself when it is used.
    Copy,
    /// `copy(x)`
    Clone,
    /// `println(x)`
    Show,
    Default,
    /// `inspect(x)`
    Inspect,
    /// `F32x4::gather(xs, x)`
    Places,
    /// The largest and smallest can be found: `Sort`, and floats by their total order.
    Key,
    /// A chain of iterators can hand it on as a value without a copy that costs something.
    Item,
    /// `x.to_json()` and `T::from_json(text)`. See `no_json` in `typeck.rs`.
    Json,
}

pub const BOUNDS: &str = "Ord, Eq, Sort, Hash, Num, Copy, Clone, Debug, Default";

impl Can {
    /// What a bound of a type parameter in a program asks for. `None`: there is no such bound.
    pub fn of_bound(bound: &str) -> Option<&'static [Can]> {
        Some(match bound {
            "Eq" | "PartialEq" => &[Can::Eq],
            "Ord" | "PartialOrd" => &[Can::Order],
            "Sort" => &[Can::Sort],
            "Hash" => &[Can::Hash],
            "Num" => &[Can::Num],
            "Copy" => &[Can::Copy],
            "Clone" => &[Can::Clone],
            "Debug" => &[Can::Show],
            "Default" => &[Can::Default],
            "Send" | "Sync" | "Sized" => &[],
            _ => return None,
        })
    }

    /// The same for a row in `builtins.rs`, which can ask for more.
    pub fn of_row_bound(bound: &str) -> Option<&'static [Can]> {
        match bound {
            "Inspect" => Some(&[Can::Inspect]),
            "Places" => Some(&[Can::Places]),
            "Key" => Some(&[Can::Key]),
            "Item" => Some(&[Can::Item]),
            "Json" => Some(&[Can::Json]),
            _ => Can::of_bound(bound),
        }
    }

    /// The bound that gives this to a type parameter.
    pub fn bound(self) -> Option<&'static str> {
        Some(match self {
            Can::Eq => "Eq",
            Can::Order => "Ord",
            Can::Sort | Can::Key => "Sort",
            Can::Hash => "Hash",
            Can::Num => "Num",
            Can::Copy => "Copy",
            Can::Clone => "Clone",
            Can::Show => "Debug",
            Can::Default => "Default",
            Can::Item => "Copy",
            Can::Inspect | Can::Places | Can::Json => return None,
        })
    }

    /// Whether a type parameter that can do this can do `other` as well.
    pub fn gives(self, other: Can) -> bool {
        self == other
            || match self {
                Can::Num => matches!(other, Can::Copy | Can::Clone | Can::Order | Can::Eq | Can::Show | Can::Item),
                Can::Sort => matches!(other, Can::Order | Can::Eq | Can::Key),
                Can::Hash => other == Can::Eq,
                Can::Order => other == Can::Eq,
                Can::Copy => matches!(other, Can::Clone | Can::Item),
                _ => false,
            }
    }

    /// "`T` .."
    pub fn lack(self) -> &'static str {
        match self {
            Can::Eq => "cannot be compared with `==`",
            Can::Order => "has no order",
            Can::Sort => "has no total order",
            Can::Hash => "has no hash",
            Can::Num => "is not a number",
            Can::Copy => "does not copy by itself",
            Can::Clone => "cannot be copied",
            Can::Show => "cannot be printed",
            Can::Default => "has no default value",
            Can::Inspect => "cannot be inspected",
            Can::Places => "does not have an index in each lane",
            Can::Key => "has no largest and smallest value",
            Can::Item => "does not copy by itself",
            Can::Json => "has no JSON",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Can::Eq => "compare the parts that matter",
            Can::Order => "numbers, `bool`, `str` and lists of them have one: compare a field",
            Can::Sort => "integers, `bool`, `str` and lists of them have one; a list of floats has `sort_f32()` or `sort_f64()`",
            Can::Hash => "integers, `bool`, `str` and lists of them have one",
            Can::Num => "only the integer and float types are",
            Can::Copy => "numbers, `bool` and types marked `@copy` do",
            Can::Clone => "move it, or keep it in one place",
            Can::Show => "print its parts",
            Can::Default => "numbers, `bool`, `str`, lists and options have one: use `unwrap_or(x)`",
            Can::Inspect => "inspect its parts",
            Can::Places => "use a `U32x4` or an `I32x4`: `U32x4::splat(i)` is the same index four times",
            Can::Key => "numbers, `bool`, `str` and lists of integers have one: take a field that is one of them",
            Can::Item => "write a loop: `for x in xs { .. }`",
            Can::Json => "numbers, `bool`, `str`, `JsonVal`, `T?`, lists, `DetMap[str, T]`, structs and enums of them have it",
        }
    }
}

/// What is known about a runtime type.
pub enum Runtime {
    Yes,
    No,
    /// If its type arguments can.
    Args,
}

/// Whether a runtime type can do something. The test `runtime_types_can_do_what_the_table_says` asks rustc.
pub fn of_runtime_type(name: &str, can: Can) -> Runtime {
    const JOBS: &[&str] = &["Task", "SmpScopeHandle", "SmpCpuScope", "ViewMut", "ViewPair", "GpuGraph", "GpuGraphBuilder", "Window"];
    const WITH_DEFAULT: &[&str] = &["DetMap", "Sampler", "F16", "Bf16", "F8E4", "F8E5", "SoaVec"];
    let capability = builtins::CAPABILITIES.contains(&name);
    let is_vector = builtins::VECTORS.iter().any(|v| v.name == name);
    if name == "Window" && can == Can::Show {
        return Runtime::Yes;
    }
    if JOBS.contains(&name) {
        return Runtime::No;
    }
    match can {
        Can::Json => Runtime::No,
        Can::Places if matches!(name, "I32x4" | "U32x4") => Runtime::Yes,
        Can::Order | Can::Sort | Can::Hash | Can::Num | Can::Places | Can::Key => Runtime::No,
        Can::Default if !WITH_DEFAULT.contains(&name) && !is_vector => Runtime::No,
        Can::Copy | Can::Item if builtins::copies(name) == Some(false) => Runtime::No,
        Can::Eq | Can::Inspect if capability => Runtime::No,
        Can::Eq if name.starts_with("StridedView") => Runtime::No,
        _ if name == "Id" => Runtime::Yes,
        Can::Default | Can::Copy | Can::Eq | Can::Clone | Can::Show | Can::Inspect | Can::Item => Runtime::Args,
    }
}
