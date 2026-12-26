//! Loops over pixels that do their channels side by side (`pixel_blocks`).

use super::*;
use crate::pixel_blocks::{ELEMENT, How, OUT, PIXELS, PixelInput, Place, Plan, Step, pixel_blocks};

impl RustGen {
    pub(super) fn plan_pixels(&self, head: &ForHead, body: &Block) -> Vec<Plan> {
        let from_zero = matches!(self.nums.num(head.start), Num::Int { range, .. } if range.lo >= 0);
        if !self.can_narrow(head) || !from_zero || self.most_rounds(head) < PIXELS as i128 {
            return Vec::new();
        }
        let mut plans = pixel_blocks(&PixelInput {
            narrow: NarrowInput {
                loop_var: head.var,
                end: head.end,
                body,
                env: &self.nums,
                unchecked: &|sp| self.hoisted.contains_key(sp) || self.proved_witnesses.contains_key(sp),
                fits: &|sp| self.fits_proved.contains(sp),
                erased: &|e| is_erased_proof_expr(e, &self.lemma_fns),
            },
            tested: &|sp| self.hoisted.contains_key(sp),
            int_name: &|e| if let Ty::Int(t) = self.ty(e) { Some(*t) } else { None },
        });
        plans.retain(|p| !p.only_x86 || self.kind != EmitKind::Wasm);
        plans
    }

    /// As many blocks as there are, and then the loop as it is written.
    pub(super) fn emit_pixels(&mut self, head: &ForHead, from: &str, to: &str, body: &Block, plans: &[Plan]) {
        self.line("{");
        self.indent += 1;
        self.line(&format!("let mut __smp_at = {};", from));
        self.line(&format!("let __smp_upto = {};", to));
        for p in plans {
            let step = p.when.as_ref().map(|n| format!(" && {} == {}", self.read_name(n), p.lanes));
            let x86 = if p.only_x86 { "cfg!(any(target_arch = \"x86\", target_arch = \"x86_64\")) && " } else { "" };
            self.line(&format!("if {}__smp_at < __smp_upto{} {{", x86, step.unwrap_or_default()));
            self.indent += 1;
            self.emit_pixel_blocks(head, p);
            self.indent -= 1;
            self.line("}");
        }
        self.emit_plain_loop(head, "__smp_at", "__smp_upto", body);
        self.indent -= 1;
        self.line("}");
    }

    fn emit_pixel_blocks(&mut self, head: &ForHead, p: &Plan) {
        let size = p.size();
        for t in &p.tables {
            let word = if t.of.iter().all(|e| matches!(e.kind, ExprKind::Int(_))) { "const" } else { "let" };
            let of: Vec<String> = t.of.iter().map(|e| format!("({}) as {}", self.expr_str(e), t.element)).collect();
            self.line(&format!("{} {}: [{}; {}] = __smp_lanes([{}]);", word, t.name, t.element, size, of.join(", ")));
        }
        let (tables, blocks): (Vec<_>, Vec<_>) = p.taken.iter().partition(|t| t.how == How::Table);
        for t in tables {
            let of = format!("&{}[..], {}", self.expr_str_raw_ident(&t.from.list), self.block_start(&t.from));
            self.line(&format!("let {} = __smp_table::<{}, {}, {}>({});", t.name, t.from.element, p.lanes, size, of));
        }
        self.line(&format!("while __smp_upto - __smp_at >= {} {{", p.pixels()));
        self.indent += 1;
        self.line(&format!("let {} = __smp_at;", head.var));
        for t in blocks {
            let of = format!("&{}[..], {}", self.expr_str_raw_ident(&t.from.list), self.block_start(&t.from));
            let take = match &t.how {
                How::Every(step) => {
                    let step = match step {
                        Step::By(n) => n.to_string(),
                        Step::Name(n) => format!("({}) as usize", self.read_name(n)),
                    };
                    format!("__smp_every::<{}, {}>({}, {})", p.lanes, size, of, step)
                }
                _ => format!("__smp_block::<{}, {}>({})", t.from.element, size, of),
            };
            self.line(&format!("let Some({}) = {} else {{ break }};", t.name, take));
            if let How::Spread(channel) = t.how {
                self.line(&format!("let {} = __smp_spread::<{}>({});", t.name, channel, t.name));
            }
        }
        let of = format!("&mut {}[..], {}", self.place_str(&p.out.list), self.block_start(&p.out));
        self.line(&format!("let Some({}) = __smp_block_mut::<{}, {}>({}) else {{ break }};", OUT, p.out.element, size, of));
        self.line(&format!("for {} in 0..{}usize {{", ELEMENT, size));
        self.indent += 1;
        let scope = self.nums.mark();
        p.bind(&mut self.nums);
        self.emit_block_body(&p.body);
        self.nums.leave(scope);
        self.indent -= 1;
        self.line("}");
        self.line(&format!("__smp_at += {};", p.pixels()));
        self.indent -= 1;
        self.line("}");
    }

    /// No list has an element at the huge number that a start before the first one gives.
    fn block_start(&self, p: &Place) -> String {
        let at = self.usize_str(&p.at);
        if p.back == 0 { at } else { format!("({}).wrapping_sub({})", at, p.back) }
    }
}
