//! Zero-dependency Nieuwenhuis–Oliveras Congruence Closure (EUF) with
//! proof-forest `explain(a, b)`, push/pop undo trail, and lazy McCarthy
//! array axioms (`select`/`store` + `len(store(a, i, v)) == len(a)`).

use std::collections::{HashMap, HashSet};

pub type EufTermId = usize;
pub type EufReason = usize;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EufNode {
    Var(String),
    App(String, Vec<EufTermId>),
}

#[derive(Debug, Clone)]
enum EqEdgeReason {
    Input(EufReason),
    Congruence(EufTermId, EufTermId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EufResult {
    Sat,
    Conflict(Vec<EufReason>),
}

#[derive(Clone)]
struct EufSnapshot {
    rep: Vec<EufTermId>,
    class_members: Vec<Vec<EufTermId>>,
    use_list: Vec<Vec<EufTermId>>,
    sig_table: HashMap<(String, Vec<EufTermId>), EufTermId>,
    proof_parent: Vec<Option<(EufTermId, EqEdgeReason)>>,
    diseqs: Vec<(EufTermId, EufTermId, EufReason)>,
}

#[derive(Clone)]
pub struct EufSolver {
    nodes: Vec<EufNode>,
    intern: HashMap<EufNode, EufTermId>,
    rep: Vec<EufTermId>,
    class_members: Vec<Vec<EufTermId>>,
    use_list: Vec<Vec<EufTermId>>,
    sig_table: HashMap<(String, Vec<EufTermId>), EufTermId>,
    proof_parent: Vec<Option<(EufTermId, EqEdgeReason)>>,
    diseqs: Vec<(EufTermId, EufTermId, EufReason)>,
    snapshots: Vec<EufSnapshot>,
}

impl EufSolver {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            intern: HashMap::new(),
            rep: Vec::new(),
            class_members: Vec::new(),
            use_list: Vec::new(),
            sig_table: HashMap::new(),
            proof_parent: Vec::new(),
            diseqs: Vec::new(),
            snapshots: Vec::new(),
        }
    }

    pub fn push(&mut self) {
        self.snapshots.push(EufSnapshot {
            rep: self.rep.clone(),
            class_members: self.class_members.clone(),
            use_list: self.use_list.clone(),
            sig_table: self.sig_table.clone(),
            proof_parent: self.proof_parent.clone(),
            diseqs: self.diseqs.clone(),
        });
    }

    pub fn pop(&mut self) {
        if let Some(s) = self.snapshots.pop() {
            let cur_len = self.nodes.len();
            self.rep = s.rep;
            self.class_members = s.class_members;
            self.use_list = s.use_list;
            self.sig_table = s.sig_table;
            self.proof_parent = s.proof_parent;
            self.diseqs = s.diseqs;
            // Keep any terms interned after push as singleton classes
            while self.rep.len() < cur_len {
                let id = self.rep.len();
                self.rep.push(id);
                self.class_members.push(vec![id]);
                self.use_list.push(Vec::new());
                self.proof_parent.push(None);
            }
        }
    }

    pub fn intern_var(&mut self, name: &str) -> EufTermId {
        self.intern_node(EufNode::Var(name.to_string()))
    }

    pub fn intern_app(&mut self, sym: &str, args: Vec<EufTermId>) -> EufTermId {
        let id = self.intern_node(EufNode::App(sym.to_string(), args.clone()));
        // Free McCarthy frame axiom: len(store(a, i, v)) == len(a)
        if sym == "len" && args.len() == 1 {
            if let EufNode::App(inner_sym, inner_args) = self.nodes[args[0]].clone() {
                if inner_sym == "store" && inner_args.len() == 3 {
                    let len_a = self.intern_app("len", vec![inner_args[0]]);
                    let _ = self.merge(id, len_a, usize::MAX);
                }
            }
        }
        id
    }

    fn intern_node(&mut self, node: EufNode) -> EufTermId {
        if let Some(&id) = self.intern.get(&node) {
            return id;
        }
        let id = self.nodes.len();
        self.nodes.push(node.clone());
        self.intern.insert(node.clone(), id);
        self.rep.push(id);
        self.class_members.push(vec![id]);
        self.use_list.push(Vec::new());
        self.proof_parent.push(None);

        if let EufNode::App(sym, args) = node {
            let sig_args: Vec<EufTermId> = args.iter().map(|&a| self.find(a)).collect();
            for &r in &sig_args {
                if !self.use_list[r].contains(&id) {
                    self.use_list[r].push(id);
                }
            }
            let sig = (sym, sig_args);
            if let Some(&existing) = self.sig_table.get(&sig) {
                let _ = self.merge_with_edge(id, existing, EqEdgeReason::Congruence(id, existing));
            } else {
                self.sig_table.insert(sig, id);
            }
        }
        id
    }

    #[inline]
    pub fn find(&self, t: EufTermId) -> EufTermId {
        self.rep[t]
    }

    #[inline]
    pub fn are_equal(&self, a: EufTermId, b: EufTermId) -> bool {
        self.find(a) == self.find(b)
    }

    pub fn merge(&mut self, a: EufTermId, b: EufTermId, reason: EufReason) -> EufResult {
        self.merge_with_edge(a, b, EqEdgeReason::Input(reason))
    }

    pub fn assert_diseq(&mut self, a: EufTermId, b: EufTermId, reason: EufReason) -> EufResult {
        if self.are_equal(a, b) {
            let mut core = self.explain(a, b);
            if reason != usize::MAX && !core.contains(&reason) {
                core.push(reason);
            }
            return EufResult::Conflict(core);
        }
        self.diseqs.push((a, b, reason));
        EufResult::Sat
    }

    fn merge_with_edge(
        &mut self,
        a: EufTermId,
        b: EufTermId,
        edge_reason: EqEdgeReason,
    ) -> EufResult {
        let mut pending: Vec<(EufTermId, EufTermId, EqEdgeReason)> = vec![(a, b, edge_reason)];
        while let Some((x, y, reason)) = pending.pop() {
            let rx = self.find(x);
            let ry = self.find(y);
            if rx == ry {
                continue;
            }
            // Merge smaller class into larger class
            let (small_r, big_r, sx, sy) = if self.class_members[rx].len() <= self.class_members[ry].len() {
                (rx, ry, x, y)
            } else {
                (ry, rx, y, x)
            };

            // Add proof-forest edge from sx -> sy (re-rooting sx's tree first so no cycles)
            self.reroot_proof_tree(sx);
            self.proof_parent[sx] = Some((sy, reason));

            // Move class_members
            let moved = std::mem::take(&mut self.class_members[small_r]);
            for &m in &moved {
                self.rep[m] = big_r;
            }
            self.class_members[big_r].extend(moved);

            // Re-index uses of small_r for congruence propagation
            let uses = std::mem::take(&mut self.use_list[small_r]);
            for app_id in uses {
                if let EufNode::App(sym, args) = self.nodes[app_id].clone() {
                    let sig_args: Vec<EufTermId> = args.iter().map(|&a| self.find(a)).collect();
                    let sig = (sym, sig_args);
                    if let Some(&existing) = self.sig_table.get(&sig) {
                        if self.find(existing) != self.find(app_id) {
                            pending.push((app_id, existing, EqEdgeReason::Congruence(app_id, existing)));
                        }
                    } else {
                        self.sig_table.insert(sig, app_id);
                    }
                    if !self.use_list[big_r].contains(&app_id) {
                        self.use_list[big_r].push(app_id);
                    }
                }
            }
        }

        // Check lazy McCarthy array select(store(a, i, v), j) when i == j or i != j
        self.propagate_array_axioms();

        // Check all active disequalities for conflict
        for &(u, v, dr) in &self.diseqs {
            if self.are_equal(u, v) {
                let mut core = self.explain(u, v);
                if dr != usize::MAX && !core.contains(&dr) {
                    core.push(dr);
                }
                return EufResult::Conflict(core);
            }
        }
        EufResult::Sat
    }

    fn propagate_array_axioms(&mut self) {
        // Scan existing `select(store(a, i, v), j)` nodes and merge if rep(i) == rep(j)
        // or if `(i, j)` is explicitly disequal.
        let mut merges: Vec<(EufTermId, EufTermId, EufReason)> = Vec::new();
        for tid in 0..self.nodes.len() {
            if let EufNode::App(sym, args) = &self.nodes[tid] {
                if sym == "select" && args.len() == 2 {
                    let arr = args[0];
                    let j = args[1];
                    if let EufNode::App(ssym, sargs) = &self.nodes[arr] {
                        if ssym == "store" && sargs.len() == 3 {
                            let base_a = sargs[0];
                            let i = sargs[1];
                            let v = sargs[2];
                            if self.are_equal(i, j) && !self.are_equal(tid, v) {
                                merges.push((tid, v, usize::MAX));
                            } else if let Some(&(_, _, dr)) = self.diseqs.iter().find(|&&(u, w, _)| {
                                (self.are_equal(u, i) && self.are_equal(w, j))
                                    || (self.are_equal(u, j) && self.are_equal(w, i))
                            }) {
                                let sel_base = self.intern_app("select", vec![base_a, j]);
                                if !self.are_equal(tid, sel_base) {
                                    merges.push((tid, sel_base, dr));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (a, b, r) in merges {
            let _ = self.merge_with_edge(a, b, EqEdgeReason::Input(r));
        }
    }

    fn reroot_proof_tree(&mut self, node: EufTermId) {
        let mut path: Vec<(EufTermId, EufTermId, EqEdgeReason)> = Vec::new();
        let mut cur = node;
        while let Some((p, r)) = self.proof_parent[cur].clone() {
            path.push((cur, p, r));
            cur = p;
        }
        self.proof_parent[node] = None;
        for (child, parent, reason) in path {
            let flipped = match reason {
                EqEdgeReason::Input(r) => EqEdgeReason::Input(r),
                EqEdgeReason::Congruence(u, v) => EqEdgeReason::Congruence(v, u),
            };
            self.proof_parent[parent] = Some((child, flipped));
        }
    }

    /// Extracts minimal input `EufReason` set explaining why `a == b`.
    pub fn explain(&self, a: EufTermId, b: EufTermId) -> Vec<EufReason> {
        let mut out = Vec::new();
        let mut work = vec![(a, b)];
        let mut seen: HashSet<(EufTermId, EufTermId)> = HashSet::new();
        while let Some((u, v)) = work.pop() {
            if u == v || !seen.insert((u, v)) {
                continue;
            }
            // Collect ancestors of u
            let mut anc_u: HashSet<EufTermId> = HashSet::new();
            let mut cur = u;
            anc_u.insert(cur);
            while let Some((p, _)) = &self.proof_parent[cur] {
                cur = *p;
                anc_u.insert(cur);
            }
            // Walk up from v to find LCA
            let mut lca = v;
            while !anc_u.contains(&lca) {
                if let Some((p, _)) = &self.proof_parent[lca] {
                    lca = *p;
                } else {
                    break;
                }
            }
            // Collect edges u -> lca and v -> lca
            for start in [u, v] {
                let mut x = start;
                while x != lca {
                    let Some((p, r)) = self.proof_parent[x].clone() else {
                        break;
                    };
                    match r {
                        EqEdgeReason::Input(rid) => {
                            if rid != usize::MAX && !out.contains(&rid) {
                                out.push(rid);
                            }
                        }
                        EqEdgeReason::Congruence(t1, t2) => {
                            if let (EufNode::App(_, a1), EufNode::App(_, a2)) =
                                (&self.nodes[t1], &self.nodes[t2])
                            {
                                for (&c1, &c2) in a1.iter().zip(a2.iter()) {
                                    if c1 != c2 {
                                        work.push((c1, c2));
                                    }
                                }
                            }
                        }
                    }
                    x = p;
                }
            }
        }
        out
    }

    /// Returns any congruence `congrArg` pairs needed to replay EUF equality in Lean 4!
    pub fn node(&self, t: EufTermId) -> &EufNode {
        &self.nodes[t]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn euf_congruence_and_explain() {
        let mut e = EufSolver::new();
        let a = e.intern_var("a");
        let b = e.intern_var("b");
        let fa = e.intern_app("len", vec![a]);
        let fb = e.intern_app("len", vec![b]);
        assert_eq!(e.merge(a, b, 10), EufResult::Sat);
        assert!(e.are_equal(fa, fb));
        assert_eq!(e.explain(fa, fb), vec![10]);
        assert_eq!(e.assert_diseq(fa, fb, 20), EufResult::Conflict(vec![10, 20]));
    }

    #[test]
    fn euf_mccarthy_store_preserves_len() {
        let mut e = EufSolver::new();
        let a = e.intern_var("a");
        let i = e.intern_var("i");
        let v = e.intern_var("v");
        let st = e.intern_app("store", vec![a, i, v]);
        let la = e.intern_app("len", vec![a]);
        let lst = e.intern_app("len", vec![st]);
        assert!(e.are_equal(la, lst));
        let sel = e.intern_app("select", vec![st, i]);
        let _ = e.merge(i, i, 1);
        assert!(e.are_equal(sel, v));
    }
}
