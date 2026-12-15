//! Bounded XPath 1.0 evaluator over [`Document`].

use std::collections::{HashMap, HashSet};

use crate::dom::arena::{Document, NodeId, NodeKind};
use crate::error::{Error, Result};
use crate::xpath::ast::{Axis, BinaryOp, Expr, NodeTest, Step};

/// Reference to either a DOM node or an element attribute in an XPath node-set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NodeRef {
    Node(NodeId),
    Attr { owner: NodeId, attr_idx: usize },
}

impl NodeRef {
    pub fn node_id(self) -> Option<NodeId> {
        match self {
            Self::Node(id) => Some(id),
            Self::Attr { .. } => None,
        }
    }
}

/// Scalar or node-set value returned by XPath 1.0 evaluation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum XPathValue {
    NodeSet(Vec<NodeRef>),
    String(String),
    Number(f64),
    Boolean(bool),
}

/// Evaluates an XPath 1.0 AST against `doc` with `context_node` and `namespaces`.
pub(crate) fn evaluate(
    doc: &Document,
    context_node: NodeId,
    expr: &Expr,
    namespaces: &HashMap<String, String>,
) -> Result<XPathValue> {
    let mut ctx = EvalCtx {
        doc,
        namespaces,
        doc_ranks: doc.document_order_ranks(),
        steps_used: 0,
        max_steps: doc.limits().max_xpath_steps,
    };
    ctx.eval_expr(expr, NodeRef::Node(context_node), 1, 1)
}

struct EvalCtx<'a> {
    doc: &'a Document,
    namespaces: &'a HashMap<String, String>,
    doc_ranks: Vec<usize>,
    steps_used: usize,
    max_steps: usize,
}

impl EvalCtx<'_> {
    fn tick(&mut self) -> Result<()> {
        self.steps_used += 1;
        if self.steps_used > self.max_steps {
            return Err(Error::LimitExceeded {
                limit: "max_xpath_steps",
                max: self.max_steps,
            });
        }
        Ok(())
    }

    fn sort_and_dedup(&self, nodes: &mut Vec<NodeRef>) {
        nodes.sort_by_key(|nr| match *nr {
            NodeRef::Node(id) => (
                self.doc_ranks.get(id.index()).copied().unwrap_or(usize::MAX),
                0usize,
            ),
            NodeRef::Attr { owner, attr_idx } => (
                self.doc_ranks.get(owner.index()).copied().unwrap_or(usize::MAX),
                attr_idx + 1,
            ),
        });
        nodes.dedup();
    }

    fn eval_expr(&mut self, expr: &Expr, node: NodeRef, pos: usize, size: usize) -> Result<XPathValue> {
        self.tick()?;
        match expr {
            Expr::Literal(s) => Ok(XPathValue::String(s.clone())),
            Expr::Number(n) => Ok(XPathValue::Number(*n)),
            Expr::Neg(inner) => {
                let v = self.eval_expr(inner, node, pos, size)?;
                Ok(XPathValue::Number(-self.to_number(&v)))
            }
            Expr::Binary { op, left, right } => self.eval_binary(*op, left, right, node, pos, size),
            Expr::Union(branches) => {
                let mut combined = Vec::new();
                for branch in branches {
                    let val = self.eval_expr(branch, node, pos, size)?;
                    match val {
                        XPathValue::NodeSet(ns) => combined.extend(ns),
                        _ => {
                            return Err(Error::XPathSyntax(
                                "XPath union '|' requires node-set operands.".to_owned(),
                            ));
                        }
                    }
                }
                self.sort_and_dedup(&mut combined);
                Ok(XPathValue::NodeSet(combined))
            }
            Expr::Path { absolute, steps } => {
                let start = if *absolute {
                    let root = match node {
                        NodeRef::Node(id) => self.doc.root_of(id),
                        NodeRef::Attr { owner, .. } => self.doc.root_of(owner),
                    };
                    vec![NodeRef::Node(root)]
                } else {
                    vec![node]
                };
                let result = self.eval_steps(start, steps)?;
                Ok(XPathValue::NodeSet(result))
            }
            Expr::Filter {
                primary,
                predicates,
                tail_steps,
            } => {
                let base = self.eval_expr(primary, node, pos, size)?;
                let mut nodes = match base {
                    XPathValue::NodeSet(ns) => ns,
                    _ => {
                        return Err(Error::XPathSyntax(
                            "XPath filter predicate requires a node-set.".to_owned(),
                        ));
                    }
                };
                for pred in predicates {
                    nodes = self.apply_predicate(nodes, pred)?;
                }
                if !tail_steps.is_empty() {
                    nodes = self.eval_steps(nodes, tail_steps)?;
                }
                Ok(XPathValue::NodeSet(nodes))
            }
            Expr::FunctionCall { name, args } => self.eval_function(name, args, node, pos, size),
        }
    }

    fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        node: NodeRef,
        pos: usize,
        size: usize,
    ) -> Result<XPathValue> {
        match op {
            BinaryOp::Or => {
                let lv = self.eval_expr(left, node, pos, size)?;
                if self.to_bool(&lv) {
                    return Ok(XPathValue::Boolean(true));
                }
                let rv = self.eval_expr(right, node, pos, size)?;
                Ok(XPathValue::Boolean(self.to_bool(&rv)))
            }
            BinaryOp::And => {
                let lv = self.eval_expr(left, node, pos, size)?;
                if !self.to_bool(&lv) {
                    return Ok(XPathValue::Boolean(false));
                }
                let rv = self.eval_expr(right, node, pos, size)?;
                Ok(XPathValue::Boolean(self.to_bool(&rv)))
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                let lv = self.eval_expr(left, node, pos, size)?;
                let rv = self.eval_expr(right, node, pos, size)?;
                Ok(XPathValue::Boolean(self.compare_eq(&lv, &rv, op == BinaryOp::Ne)))
            }
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let lv = self.eval_expr(left, node, pos, size)?;
                let rv = self.eval_expr(right, node, pos, size)?;
                Ok(XPathValue::Boolean(self.compare_rel(&lv, &rv, op)))
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                let lv = self.eval_expr(left, node, pos, size)?;
                let rv = self.eval_expr(right, node, pos, size)?;
                let a = self.to_number(&lv);
                let b = self.to_number(&rv);
                let res = match op {
                    BinaryOp::Add => a + b,
                    BinaryOp::Sub => a - b,
                    BinaryOp::Mul => a * b,
                    BinaryOp::Div => a / b,
                    BinaryOp::Mod => a % b,
                    _ => unreachable!(),
                };
                Ok(XPathValue::Number(res))
            }
        }
    }

    fn eval_steps(&mut self, mut current: Vec<NodeRef>, steps: &[Step]) -> Result<Vec<NodeRef>> {
        for step in steps {
            let mut next_all = Vec::new();
            for ctx_node in current {
                self.tick()?;
                let mut candidates = self.select_axis(ctx_node, step.axis, &step.node_test)?;
                if !step.predicates.is_empty() {
                    if step.axis.is_reverse() {
                        candidates.reverse();
                    }
                    for pred in &step.predicates {
                        candidates = self.apply_predicate(candidates, pred)?;
                    }
                }
                next_all.extend(candidates);
            }
            self.sort_and_dedup(&mut next_all);
            current = next_all;
            if current.is_empty() {
                break;
            }
        }
        Ok(current)
    }

    fn apply_predicate(&mut self, candidates: Vec<NodeRef>, pred: &Expr) -> Result<Vec<NodeRef>> {
        let size = candidates.len();
        let mut kept = Vec::new();
        for (idx, candidate) in candidates.into_iter().enumerate() {
            let pos = idx + 1;
            let val = self.eval_expr(pred, candidate, pos, size)?;
            let keep = match val {
                XPathValue::Number(n) => (n - pos as f64).abs() == 0.0,
                other => self.to_bool(&other),
            };
            if keep {
                kept.push(candidate);
            }
        }
        Ok(kept)
    }

    fn select_axis(&mut self, ctx: NodeRef, axis: Axis, test: &NodeTest) -> Result<Vec<NodeRef>> {
        // Validate namespace prefix before scanning so unknown prefixes fail even on empty results.
        self.validate_node_test_prefix(test)?;

        let mut out = Vec::new();
        match axis {
            Axis::Current => {
                if self.matches_node_test(ctx, axis, test) {
                    out.push(ctx);
                }
            }
            Axis::Attribute => {
                if let NodeRef::Node(id) = ctx
                    && let Some(el) = self.doc.element(id)
                {
                    for idx in 0..el.attrs.len() {
                        let attr_ref = NodeRef::Attr {
                            owner: id,
                            attr_idx: idx,
                        };
                        if self.matches_node_test(attr_ref, axis, test) {
                            out.push(attr_ref);
                        }
                    }
                }
            }
            Axis::Namespace => {
                // Namespace axis is rarely used in CSS/DOM queries; returns empty node-set here.
            }
            Axis::Parent => {
                let parent = match ctx {
                    NodeRef::Node(id) => self.doc.parent(id),
                    NodeRef::Attr { owner, .. } => Some(owner),
                };
                if let Some(p) = parent {
                    let nr = NodeRef::Node(p);
                    if self.matches_node_test(nr, axis, test) {
                        out.push(nr);
                    }
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                let mut cur = match ctx {
                    NodeRef::Node(id) => {
                        if axis == Axis::AncestorOrSelf {
                            Some(id)
                        } else {
                            self.doc.parent(id)
                        }
                    }
                    NodeRef::Attr { owner, .. } => Some(owner),
                };
                let mut rev = Vec::new();
                while let Some(id) = cur {
                    let nr = NodeRef::Node(id);
                    if self.matches_node_test(nr, axis, test) {
                        rev.push(nr);
                    }
                    cur = self.doc.parent(id);
                }
                rev.reverse(); // document order
                out = rev;
            }
            Axis::Child => {
                if let NodeRef::Node(id) = ctx
                    && let Some(node) = self.doc.node(id)
                {
                    for &child in &node.children {
                        let nr = NodeRef::Node(child);
                        if self.matches_node_test(nr, axis, test) {
                            out.push(nr);
                        }
                    }
                }
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                if let NodeRef::Node(id) = ctx {
                    let mut stack = Vec::new();
                    if axis == Axis::DescendantOrSelf {
                        stack.push(id);
                    } else if let Some(node) = self.doc.node(id) {
                        for &c in node.children.iter().rev() {
                            stack.push(c);
                        }
                    }
                    while let Some(curr) = stack.pop() {
                        self.tick()?;
                        let nr = NodeRef::Node(curr);
                        if self.matches_node_test(nr, axis, test) {
                            out.push(nr);
                        }
                        if let Some(node) = self.doc.node(curr) {
                            for &c in node.children.iter().rev() {
                                stack.push(c);
                            }
                        }
                    }
                }
            }
            Axis::FollowingSibling => {
                if let NodeRef::Node(id) = ctx
                    && let Some(parent) = self.doc.parent(id)
                    && let Some(pnode) = self.doc.node(parent)
                    && let Some(pos) = pnode.children.iter().position(|&c| c == id)
                {
                    for &sib in &pnode.children[pos + 1..] {
                        let nr = NodeRef::Node(sib);
                        if self.matches_node_test(nr, axis, test) {
                            out.push(nr);
                        }
                    }
                }
            }
            Axis::PrecedingSibling => {
                if let NodeRef::Node(id) = ctx
                    && let Some(parent) = self.doc.parent(id)
                    && let Some(pnode) = self.doc.node(parent)
                    && let Some(pos) = pnode.children.iter().position(|&c| c == id)
                {
                    for &sib in &pnode.children[..pos] {
                        let nr = NodeRef::Node(sib);
                        if self.matches_node_test(nr, axis, test) {
                            out.push(nr);
                        }
                    }
                }
            }
            Axis::Following => {
                if let NodeRef::Node(id) = ctx {
                    let mut cur = Some(id);
                    while let Some(node_id) = cur {
                        if let Some(parent) = self.doc.parent(node_id)
                            && let Some(pnode) = self.doc.node(parent)
                            && let Some(pos) = pnode.children.iter().position(|&c| c == node_id)
                        {
                            for &sib in &pnode.children[pos + 1..] {
                                self.collect_subtree(sib, axis, test, &mut out)?;
                            }
                        }
                        cur = self.doc.parent(node_id);
                    }
                }
            }
            Axis::Preceding => {
                if let NodeRef::Node(id) = ctx {
                    let mut ancestors = HashSet::new();
                    let mut cur = Some(id);
                    while let Some(a) = cur {
                        ancestors.insert(a);
                        cur = self.doc.parent(a);
                    }
                    let my_rank = self.doc_ranks.get(id.index()).copied().unwrap_or(0);
                    let root = self.doc.root_of(id);
                    let mut stack = vec![root];
                    while let Some(curr) = stack.pop() {
                        self.tick()?;
                        let r = self.doc_ranks.get(curr.index()).copied().unwrap_or(usize::MAX);
                        if r >= my_rank {
                            continue;
                        }
                        if !ancestors.contains(&curr) {
                            let nr = NodeRef::Node(curr);
                            if self.matches_node_test(nr, axis, test) {
                                out.push(nr);
                            }
                        }
                        if let Some(node) = self.doc.node(curr) {
                            for &c in node.children.iter().rev() {
                                stack.push(c);
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn collect_subtree(
        &mut self,
        start: NodeId,
        axis: Axis,
        test: &NodeTest,
        out: &mut Vec<NodeRef>,
    ) -> Result<()> {
        let mut stack = vec![start];
        while let Some(curr) = stack.pop() {
            self.tick()?;
            let nr = NodeRef::Node(curr);
            if self.matches_node_test(nr, axis, test) {
                out.push(nr);
            }
            if let Some(node) = self.doc.node(curr) {
                for &c in node.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
        Ok(())
    }

    fn validate_node_test_prefix(&self, test: &NodeTest) -> Result<()> {
        let prefix = match test {
            NodeTest::PrefixWildcard(p) => Some(p.as_str()),
            NodeTest::Name { prefix: Some(p), .. } => Some(p.as_str()),
            _ => None,
        };
        if let Some(p) = prefix
            && p != "xml"
            && !self.namespaces.contains_key(p)
        {
            return Err(Error::UnknownNamespacePrefix(p.to_owned()));
        }
        Ok(())
    }

    fn matches_node_test(&self, nr: NodeRef, axis: Axis, test: &NodeTest) -> bool {
        match nr {
            NodeRef::Attr { owner, attr_idx } => {
                let Some(el) = self.doc.element(owner) else {
                    return false;
                };
                let Some(attr) = el.attrs.get(attr_idx) else {
                    return false;
                };
                match test {
                    NodeTest::Any | NodeTest::Node => true,
                    NodeTest::PrefixWildcard(prefix) => {
                        let expected_ns = self.resolve_prefix(prefix);
                        expected_ns.is_some() && attr.namespace_uri.as_deref() == expected_ns
                    }
                    NodeTest::Name { prefix, local } => {
                        if let Some(p) = prefix {
                            let expected_ns = self.resolve_prefix(p);
                            attr.local_name == *local
                                && (attr.namespace_uri.as_deref() == expected_ns
                                    || (attr.namespace_uri.is_none()
                                        && attr.prefix.as_deref() == Some(p.as_str())))
                        } else {
                            attr.namespace_uri.is_none() && attr.name == *local
                        }
                    }
                    NodeTest::Text | NodeTest::Comment | NodeTest::ProcessingInstruction(_) => false,
                }
            }
            NodeRef::Node(id) => {
                if axis == Axis::Attribute {
                    return false;
                }
                let Some(node) = self.doc.node(id) else {
                    return false;
                };
                match test {
                    NodeTest::Node => true,
                    NodeTest::Text => matches!(node.kind, NodeKind::Text(_) | NodeKind::CData(_)),
                    NodeTest::Comment => matches!(node.kind, NodeKind::Comment(_)),
                    NodeTest::ProcessingInstruction(expected) => match &node.kind {
                        NodeKind::ProcessingInstruction { target, .. } => {
                            expected.as_deref().is_none_or(|e| e == target)
                        }
                        _ => false,
                    },
                    NodeTest::Any => matches!(node.kind, NodeKind::Element(_)),
                    NodeTest::PrefixWildcard(prefix) => match &node.kind {
                        NodeKind::Element(el) => {
                            let expected_ns = self.resolve_prefix(prefix);
                            expected_ns.is_some() && el.namespace_uri.as_deref() == expected_ns
                        }
                        _ => false,
                    },
                    NodeTest::Name { prefix, local } => match &node.kind {
                        NodeKind::Element(el) => {
                            if let Some(p) = prefix {
                                let expected_ns = self.resolve_prefix(p);
                                el.local_name == *local && el.namespace_uri.as_deref() == expected_ns
                            } else {
                                el.namespace_uri.is_none() && el.name == *local
                            }
                        }
                        _ => false,
                    },
                }
            }
        }
    }

    fn resolve_prefix(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some("http://www.w3.org/XML/1998/namespace");
        }
        self.namespaces.get(prefix).map(String::as_str)
    }

    fn string_value_of(&self, nr: NodeRef) -> String {
        match nr {
            NodeRef::Node(id) => self.doc.text_content(id),
            NodeRef::Attr { owner, attr_idx } => self
                .doc
                .element(owner)
                .and_then(|el| el.attrs.get(attr_idx))
                .map(|a| a.value.clone())
                .unwrap_or_default(),
        }
    }

    fn to_string(&self, val: &XPathValue) -> String {
        match val {
            XPathValue::String(s) => s.clone(),
            XPathValue::Boolean(b) => if *b { "true" } else { "false" }.to_owned(),
            XPathValue::Number(n) => format_xpath_number(*n),
            XPathValue::NodeSet(ns) => ns.first().map(|nr| self.string_value_of(*nr)).unwrap_or_default(),
        }
    }

    fn to_bool(&self, val: &XPathValue) -> bool {
        match val {
            XPathValue::Boolean(b) => *b,
            XPathValue::Number(n) => !n.is_nan() && *n != 0.0,
            XPathValue::String(s) => !s.is_empty(),
            XPathValue::NodeSet(ns) => !ns.is_empty(),
        }
    }

    fn to_number(&self, val: &XPathValue) -> f64 {
        match val {
            XPathValue::Number(n) => *n,
            XPathValue::Boolean(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            XPathValue::String(s) => parse_xpath_number(s),
            XPathValue::NodeSet(_) => parse_xpath_number(&self.to_string(val)),
        }
    }

    fn compare_eq(&self, left: &XPathValue, right: &XPathValue, negate: bool) -> bool {
        let eq = |a: &str, b: &str| if negate { a != b } else { a == b };
        let eq_num = |a: f64, b: f64| if negate { a != b } else { a == b };
        let eq_bool = |a: bool, b: bool| if negate { a != b } else { a == b };

        match (left, right) {
            (XPathValue::NodeSet(l), XPathValue::NodeSet(r)) => {
                for a in l {
                    let sa = self.string_value_of(*a);
                    for b in r {
                        if eq(&sa, &self.string_value_of(*b)) {
                            return true;
                        }
                    }
                }
                false
            }
            (XPathValue::NodeSet(ns), other) | (other, XPathValue::NodeSet(ns)) => match other {
                XPathValue::Boolean(b) => eq_bool(!ns.is_empty(), *b),
                XPathValue::Number(n) => ns
                    .iter()
                    .any(|nr| eq_num(parse_xpath_number(&self.string_value_of(*nr)), *n)),
                XPathValue::String(s) => ns.iter().any(|nr| eq(&self.string_value_of(*nr), s)),
                XPathValue::NodeSet(_) => unreachable!(),
            },
            (XPathValue::Boolean(_), _) | (_, XPathValue::Boolean(_)) => {
                eq_bool(self.to_bool(left), self.to_bool(right))
            }
            (XPathValue::Number(_), _) | (_, XPathValue::Number(_)) => {
                eq_num(self.to_number(left), self.to_number(right))
            }
            _ => eq(&self.to_string(left), &self.to_string(right)),
        }
    }

    fn compare_rel(&self, left: &XPathValue, right: &XPathValue, op: BinaryOp) -> bool {
        let cmp = |a: f64, b: f64| match op {
            BinaryOp::Lt => a < b,
            BinaryOp::Le => a <= b,
            BinaryOp::Gt => a > b,
            BinaryOp::Ge => a >= b,
            _ => false,
        };
        match (left, right) {
            (XPathValue::NodeSet(l), XPathValue::NodeSet(r)) => {
                for a in l {
                    let na = parse_xpath_number(&self.string_value_of(*a));
                    for b in r {
                        if cmp(na, parse_xpath_number(&self.string_value_of(*b))) {
                            return true;
                        }
                    }
                }
                false
            }
            (XPathValue::NodeSet(l), r) => {
                let nr = self.to_number(r);
                l.iter()
                    .any(|a| cmp(parse_xpath_number(&self.string_value_of(*a)), nr))
            }
            (l, XPathValue::NodeSet(r)) => {
                let nl = self.to_number(l);
                r.iter()
                    .any(|b| cmp(nl, parse_xpath_number(&self.string_value_of(*b))))
            }
            _ => cmp(self.to_number(left), self.to_number(right)),
        }
    }

    fn eval_function(
        &mut self,
        name: &str,
        args: &[Expr],
        node: NodeRef,
        pos: usize,
        size: usize,
    ) -> Result<XPathValue> {
        let mut evaluated = Vec::with_capacity(args.len());
        for arg in args {
            evaluated.push(self.eval_expr(arg, node, pos, size)?);
        }

        match name {
            "last" => Ok(XPathValue::Number(size as f64)),
            "position" => Ok(XPathValue::Number(pos as f64)),
            "count" => match evaluated.first() {
                Some(XPathValue::NodeSet(ns)) => Ok(XPathValue::Number(ns.len() as f64)),
                _ => Err(Error::XPathSyntax("count() expects a node-set.".to_owned())),
            },
            "id" => {
                let arg = evaluated
                    .first()
                    .ok_or_else(|| Error::XPathSyntax("id() requires 1 argument.".to_owned()))?;
                let mut ids = Vec::new();
                match arg {
                    XPathValue::NodeSet(ns) => {
                        for nr in ns {
                            for tok in self.string_value_of(*nr).split_whitespace() {
                                ids.push(tok.to_owned());
                            }
                        }
                    }
                    other => {
                        for tok in self.to_string(other).split_whitespace() {
                            ids.push(tok.to_owned());
                        }
                    }
                }
                let mut found = Vec::new();
                for target in ids {
                    if let Some(el_id) = self.doc.get_element_by_id(&target) {
                        found.push(NodeRef::Node(el_id));
                    }
                }
                self.sort_and_dedup(&mut found);
                Ok(XPathValue::NodeSet(found))
            }
            "local-name" => {
                let target = self.first_arg_or_context(&evaluated, node)?;
                let name = match target {
                    Some(NodeRef::Node(id)) => match self.doc.node(id).map(|n| &n.kind) {
                        Some(NodeKind::Element(el)) => el.local_name.clone(),
                        Some(NodeKind::ProcessingInstruction { target, .. }) => target.clone(),
                        _ => String::new(),
                    },
                    Some(NodeRef::Attr { owner, attr_idx }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(attr_idx))
                        .map(|a| a.local_name.clone())
                        .unwrap_or_default(),
                    None => String::new(),
                };
                Ok(XPathValue::String(name))
            }
            "namespace-uri" => {
                let target = self.first_arg_or_context(&evaluated, node)?;
                let uri = match target {
                    Some(NodeRef::Node(id)) => self
                        .doc
                        .element(id)
                        .and_then(|el| el.namespace_uri.clone())
                        .unwrap_or_default(),
                    Some(NodeRef::Attr { owner, attr_idx }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(attr_idx))
                        .and_then(|a| a.namespace_uri.clone())
                        .unwrap_or_default(),
                    None => String::new(),
                };
                Ok(XPathValue::String(uri))
            }
            "name" => {
                let target = self.first_arg_or_context(&evaluated, node)?;
                let name = match target {
                    Some(NodeRef::Node(id)) => match self.doc.node(id).map(|n| &n.kind) {
                        Some(NodeKind::Element(el)) => el.name.clone(),
                        Some(NodeKind::ProcessingInstruction { target, .. }) => target.clone(),
                        _ => String::new(),
                    },
                    Some(NodeRef::Attr { owner, attr_idx }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(attr_idx))
                        .map(|a| a.name.clone())
                        .unwrap_or_default(),
                    None => String::new(),
                };
                Ok(XPathValue::String(name))
            }
            "string" => {
                let s = match evaluated.first() {
                    Some(v) => self.to_string(v),
                    None => self.string_value_of(node),
                };
                Ok(XPathValue::String(s))
            }
            "concat" => {
                let mut out = String::new();
                for v in &evaluated {
                    out.push_str(&self.to_string(v));
                }
                Ok(XPathValue::String(out))
            }
            "starts-with" => {
                let a = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let b = evaluated.get(1).map(|v| self.to_string(v)).unwrap_or_default();
                Ok(XPathValue::Boolean(a.starts_with(&b)))
            }
            "contains" => {
                let a = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let b = evaluated.get(1).map(|v| self.to_string(v)).unwrap_or_default();
                Ok(XPathValue::Boolean(a.contains(&b)))
            }
            "substring-before" => {
                let a = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let b = evaluated.get(1).map(|v| self.to_string(v)).unwrap_or_default();
                let res = a.find(&b).map(|idx| a[..idx].to_owned()).unwrap_or_default();
                Ok(XPathValue::String(res))
            }
            "substring-after" => {
                let a = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let b = evaluated.get(1).map(|v| self.to_string(v)).unwrap_or_default();
                let res = a
                    .find(&b)
                    .map(|idx| a[idx + b.len()..].to_owned())
                    .unwrap_or_default();
                Ok(XPathValue::String(res))
            }
            "substring" => {
                let s = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let start = evaluated.get(1).map(|v| self.to_number(v)).unwrap_or(f64::NAN);
                let len = evaluated.get(2).map(|v| self.to_number(v));
                Ok(XPathValue::String(xpath_substring(&s, start, len)))
            }
            "string-length" => {
                let s = match evaluated.first() {
                    Some(v) => self.to_string(v),
                    None => self.string_value_of(node),
                };
                Ok(XPathValue::Number(s.chars().count() as f64))
            }
            "normalize-space" => {
                let s = match evaluated.first() {
                    Some(v) => self.to_string(v),
                    None => self.string_value_of(node),
                };
                let parts: Vec<&str> = s
                    .split([' ', '\t', '\r', '\n'])
                    .filter(|p| !p.is_empty())
                    .collect();
                Ok(XPathValue::String(parts.join(" ")))
            }
            "translate" => {
                let s = evaluated.first().map(|v| self.to_string(v)).unwrap_or_default();
                let from: Vec<char> = evaluated
                    .get(1)
                    .map(|v| self.to_string(v))
                    .unwrap_or_default()
                    .chars()
                    .collect();
                let to: Vec<char> = evaluated
                    .get(2)
                    .map(|v| self.to_string(v))
                    .unwrap_or_default()
                    .chars()
                    .collect();
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    if let Some(idx) = from.iter().position(|&c| c == ch) {
                        if let Some(&rep) = to.get(idx) {
                            out.push(rep);
                        }
                    } else {
                        out.push(ch);
                    }
                }
                Ok(XPathValue::String(out))
            }
            "boolean" => {
                let b = evaluated.first().is_some_and(|v| self.to_bool(v));
                Ok(XPathValue::Boolean(b))
            }
            "not" => {
                let b = evaluated.first().is_some_and(|v| self.to_bool(v));
                Ok(XPathValue::Boolean(!b))
            }
            "true" => Ok(XPathValue::Boolean(true)),
            "false" => Ok(XPathValue::Boolean(false)),
            "lang" => {
                let needle = evaluated
                    .first()
                    .map(|v| self.to_string(v))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let mut cur = match node {
                    NodeRef::Node(id) => Some(id),
                    NodeRef::Attr { owner, .. } => Some(owner),
                };
                let mut matched = false;
                while let Some(id) = cur {
                    if let Some(el) = self.doc.element(id)
                        && let Some(lang) = el.get_attr("xml:lang").or_else(|| el.get_attr("lang"))
                    {
                        let lang_lower = lang.to_ascii_lowercase();
                        matched = lang_lower == needle || lang_lower.starts_with(&format!("{needle}-"));
                        break;
                    }
                    cur = self.doc.parent(id);
                }
                Ok(XPathValue::Boolean(matched))
            }
            "number" => {
                let n = match evaluated.first() {
                    Some(v) => self.to_number(v),
                    None => parse_xpath_number(&self.string_value_of(node)),
                };
                Ok(XPathValue::Number(n))
            }
            "sum" => match evaluated.first() {
                Some(XPathValue::NodeSet(ns)) => {
                    let mut total = 0.0;
                    for nr in ns {
                        total += parse_xpath_number(&self.string_value_of(*nr));
                    }
                    Ok(XPathValue::Number(total))
                }
                _ => Err(Error::XPathSyntax("sum() expects a node-set.".to_owned())),
            },
            "floor" => {
                let n = evaluated.first().map(|v| self.to_number(v)).unwrap_or(f64::NAN);
                Ok(XPathValue::Number(n.floor()))
            }
            "ceiling" => {
                let n = evaluated.first().map(|v| self.to_number(v)).unwrap_or(f64::NAN);
                Ok(XPathValue::Number(n.ceil()))
            }
            "round" => {
                let n = evaluated.first().map(|v| self.to_number(v)).unwrap_or(f64::NAN);
                Ok(XPathValue::Number(xpath_round(n)))
            }
            other => Err(Error::XPathSyntax(format!("Unknown XPath function '{other}()'."))),
        }
    }

    fn first_arg_or_context(&self, args: &[XPathValue], context: NodeRef) -> Result<Option<NodeRef>> {
        match args.first() {
            None => Ok(Some(context)),
            Some(XPathValue::NodeSet(ns)) => Ok(ns.first().copied()),
            Some(_) => Err(Error::XPathSyntax(
                "Function expects a node-set argument.".to_owned(),
            )),
        }
    }
}

fn parse_xpath_number(s: &str) -> f64 {
    let trimmed = s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'));
    if trimmed.is_empty() {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn format_xpath_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n == 0.0 {
        return "0".to_owned();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// XPath 1.0 `round()` rounds towards +infinity on ties (unlike Rust's `f64::round`).
fn xpath_round(n: f64) -> f64 {
    if n.is_nan() || n.is_infinite() || n == 0.0 {
        return n;
    }
    (n + 0.5).floor()
}

fn xpath_substring(s: &str, start: f64, len: Option<f64>) -> String {
    if start.is_nan() {
        return String::new();
    }
    let start_rounded = xpath_round(start);
    let end_rounded = match len {
        Some(l) => {
            if l.is_nan() {
                return String::new();
            }
            start_rounded + xpath_round(l)
        }
        None => f64::INFINITY,
    };

    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        let pos = (idx + 1) as f64;
        if pos >= start_rounded && pos < end_rounded {
            out.push(ch);
        }
    }
    out
}
