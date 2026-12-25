//! Bounded XPath 1.0 evaluator over [`Document`].

use std::collections::{HashMap, HashSet};

use crate::dom::arena::{CrawlerNode, Document, NodeId, NodeKind};
use crate::error::{Error, Result};
use crate::xpath::ast::{Axis, BinaryOp, Expr, NodeTest, Step};

/// A node of an XPath node-set: a document node or an attribute.
pub(crate) type NodeRef = CrawlerNode;

/// A predicate on a value that is not a node-set, a union of values that are not node-sets, an
/// argument of the wrong type: libxml2 stops with "Invalid type".
const INVALID_TYPE: &str = "XPath expression is not valid for its value: Invalid type.";
/// A call of a function with a number of arguments it does not take.
const INVALID_ARITY: &str = "XPath expression is not valid for its value: Invalid number of arguments.";
/// `last()` outside a predicate: libxml2 gives the context node no position and no size there.
const INVALID_CONTEXT_SIZE: &str = "XPath expression is not valid for its value: Invalid context size.";
/// `position()` outside a predicate.
const INVALID_CONTEXT_POSITION: &str =
    "XPath expression is not valid for its value: Invalid context position.";
/// The blanks that separate words for libxml2 (`IS_BLANK_CH`).
const XML_BLANKS: [char; 4] = [' ', '\t', '\n', '\r'];

/// Whether a predicate is `[1]` or `[last()]`, the only ones libxml2 applies to a value that is
/// not a node-set.
fn keeps_any_value(predicate: &Expr) -> bool {
    match predicate {
        Expr::Number(n) => *n == 1.0,
        Expr::FunctionCall { name, args } => name == "last" && args.is_empty(),
        _ => false,
    }
}

/// The position of a last predicate `[n]` that `xmlXPathIsPositionalPredicate()` recognises: a
/// number literal equal to an integer an `int` can hold. `[-1]` is not one, as libxml2 compiles
/// its sign apart from the number.
fn positional_position(predicate: &Expr) -> Option<isize> {
    let Expr::Number(number) = predicate else {
        return None;
    };
    let position = *number as i32;
    (*number > f64::from(i32::MIN) && *number < f64::from(i32::MAX) && *number == f64::from(position))
        .then_some(position as isize)
}

/// The `position`-th node of `candidates`, counting from 1; none when there is no such node.
fn nth_nodes(candidates: Vec<NodeRef>, position: isize) -> Vec<NodeRef> {
    usize::try_from(position - 1)
        .ok()
        .and_then(|index| candidates.into_iter().nth(index))
        .into_iter()
        .collect()
}

/// Scalar or node-set value returned by XPath 1.0 evaluation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum XPathValue {
    NodeSet(Vec<NodeRef>),
    String(String),
    Number(f64),
    Boolean(bool),
}

/// Evaluates an XPath 1.0 AST against one document, for as many context nodes as it is asked.
///
/// A part of the expression that reads nothing of its context (see [`Expr::is_context_free`]) is
/// evaluated once, not once per context node: PHP's libxml2 has no step budget, and a predicate
/// such as `[//th[contains(., 'Total')]]`, read again for every node of a table, would spend the
/// port's on a page of a thousand elements. What is cached holds for one set of namespace
/// bindings: other bindings start over.
pub(crate) struct EvalCtx<'a> {
    doc: &'a Document,
    namespaces: HashMap<String, String>,
    doc_ranks: Vec<usize>,
    steps_used: usize,
    max_steps: usize,
    /// What each context-free node of the expression answered, by the address of that node.
    context_free: HashMap<usize, XPathValue>,
}

impl<'a> EvalCtx<'a> {
    pub(crate) fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            namespaces: HashMap::new(),
            doc_ranks: doc.document_order_ranks(),
            steps_used: 0,
            max_steps: doc.limits().max_xpath_steps,
            context_free: HashMap::new(),
        }
    }

    /// Evaluates `expr` with `context_node`, resolving prefixes with `namespaces`.
    ///
    /// Outside predicates the context node has neither a position nor a size, as in libxml2: there
    /// `position()` and `last()` are errors. The nodes of the `namespace` axis take part in an
    /// expression, as in `count(namespace::*)`, but a node-set the expression answers with leaves
    /// them out: PHP's crawler gives no node for them. The step budget starts again with each call.
    pub(crate) fn evaluate(
        &mut self,
        expr: &Expr,
        context_node: NodeRef,
        namespaces: &HashMap<String, String>,
    ) -> Result<XPathValue> {
        if self.namespaces != *namespaces {
            self.namespaces = namespaces.clone();
            self.context_free.clear();
        }
        self.steps_used = 0;
        match self.eval_expr(expr, context_node, 0, 0)? {
            XPathValue::NodeSet(mut nodes) => {
                nodes.retain(|node| !matches!(node, NodeRef::Namespace { .. }));
                Ok(XPathValue::NodeSet(nodes))
            }
            other => Ok(other),
        }
    }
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
        // Document order puts an element first, then its namespaces, then its attributes.
        nodes.sort_by_key(|nr| match *nr {
            NodeRef::Node(id) => (
                self.doc_ranks.get(id.index()).copied().unwrap_or(usize::MAX),
                0,
                0,
            ),
            NodeRef::Namespace { owner, index } => (
                self.doc_ranks.get(owner.index()).copied().unwrap_or(usize::MAX),
                1,
                index,
            ),
            NodeRef::Attribute { owner, index } => (
                self.doc_ranks.get(owner.index()).copied().unwrap_or(usize::MAX),
                2,
                index,
            ),
        });
        nodes.dedup();
    }

    fn eval_expr(&mut self, expr: &Expr, node: NodeRef, pos: usize, size: usize) -> Result<XPathValue> {
        self.tick()?;
        if expr.is_context_free() {
            // The address of the expression's node tells the nodes of the tree apart.
            let key = std::ptr::from_ref(expr) as usize;
            if let Some(value) = self.context_free.get(&key) {
                return Ok(match value {
                    XPathValue::NodeSet(nodes) => XPathValue::NodeSet(nodes.clone()),
                    other => other.clone(),
                });
            }
            let value = self.eval_tree(expr, node, pos, size)?;
            self.context_free.insert(key, value.clone());
            return Ok(value);
        }
        self.eval_tree(expr, node, pos, size)
    }

    fn eval_tree(&mut self, expr: &Expr, node: NodeRef, pos: usize, size: usize) -> Result<XPathValue> {
        match expr {
            Expr::Literal(s) => Ok(XPathValue::String(s.clone())),
            Expr::Number(n) => Ok(XPathValue::Number(*n)),
            Expr::Neg(inner) => {
                let v = self.eval_expr(inner, node, pos, size)?;
                Ok(XPathValue::Number(-self.to_number(&v)))
            }
            Expr::Filter {
                primary,
                predicates,
                tail_steps,
            } => self.eval_filter(primary, predicates, tail_steps, node, pos, size),
            Expr::Binary { op, left, right } => self.eval_binary(*op, left, right, node, pos, size),
            Expr::Union(branches) => {
                let mut combined = Vec::new();
                for branch in branches {
                    let val = self.eval_expr(branch, node, pos, size)?;
                    match val {
                        XPathValue::NodeSet(ns) => combined.extend(ns),
                        _ => return Err(Error::XPathSyntax(INVALID_TYPE.to_owned())),
                    }
                }
                self.sort_and_dedup(&mut combined);
                Ok(XPathValue::NodeSet(combined))
            }
            Expr::Path { absolute, steps } => {
                let start = if *absolute {
                    let root = match node {
                        NodeRef::Node(id) => self.doc.root_of(id),
                        NodeRef::Attribute { owner, .. } | NodeRef::Namespace { owner, .. } => {
                            self.doc.root_of(owner)
                        }
                    };
                    vec![NodeRef::Node(root)]
                } else {
                    vec![node]
                };
                let result = self.eval_steps(start, steps)?;
                Ok(XPathValue::NodeSet(result))
            }
            Expr::FunctionCall { name, args } => self.eval_function(name, args, node, pos, size),
        }
    }

    /// A filter expression, `$primary[$predicate]…`: the predicates select from a node-set.
    ///
    /// On any other value libxml2 keeps the value only for the single predicate `[1]` or
    /// `[last()]`, whatever the value is, and stops with "Invalid type" for anything else: other
    /// predicates, more than one, a number or string literal as the primary, or a step after the
    /// predicates.
    fn eval_filter(
        &mut self,
        primary: &Expr,
        predicates: &[Expr],
        tail_steps: &[Step],
        node: NodeRef,
        pos: usize,
        size: usize,
    ) -> Result<XPathValue> {
        let base = self.eval_expr(primary, node, pos, size)?;
        let XPathValue::NodeSet(mut nodes) = base else {
            let literal_primary = matches!(primary, Expr::Literal(_) | Expr::Number(_));
            let [predicate] = predicates else {
                return Err(Error::XPathSyntax(INVALID_TYPE.to_owned()));
            };
            if literal_primary || !tail_steps.is_empty() || !keeps_any_value(predicate) {
                return Err(Error::XPathSyntax(INVALID_TYPE.to_owned()));
            }
            return Ok(base);
        };
        for pred in predicates {
            nodes = self.apply_predicate(nodes, pred)?;
        }
        if !tail_steps.is_empty() {
            nodes = self.eval_steps(nodes, tail_steps)?;
        }
        Ok(XPathValue::NodeSet(nodes))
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
        // A step with a prefix no namespace answers for fails even where an earlier step found
        // nothing: libxml2 resolves the prefix when it evaluates the step, not per node.
        for step in steps {
            self.validate_node_test_prefix(&step.node_test)?;
        }
        for step in steps {
            let mut next_all = Vec::new();
            for ctx_node in current {
                self.tick()?;
                let mut candidates = self.select_axis(ctx_node, step.axis, &step.node_test)?;
                if !step.predicates.is_empty() {
                    if step.axis.is_reverse() {
                        candidates.reverse();
                    }
                    candidates = self.apply_step_predicates(candidates, &step.predicates)?;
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

    /// Whether a predicate holds for the node at `pos`: a number selects that position, anything
    /// else is converted to a boolean.
    fn predicate_holds(&self, value: &XPathValue, pos: usize) -> bool {
        match value {
            XPathValue::Number(n) => (n - pos as f64).abs() == 0.0,
            other => self.to_bool(other),
        }
    }

    /// The predicates of a step, as `xmlXPathNodeCollectAndTest()` applies them. A last
    /// predicate that is an integer literal, `[n]`, is positional: it takes the n-th of the
    /// nodes the other predicates keep. The last of those stops after the n-th node it keeps,
    /// and evaluates nothing at all once fewer than `n` nodes are left for it: on two `a`
    /// elements `//a[name('x')][3]` raises no error in PHP, where `//a[name('x')][1]` does.
    fn apply_step_predicates(
        &mut self,
        candidates: Vec<NodeRef>,
        predicates: &[Expr],
    ) -> Result<Vec<NodeRef>> {
        let Some((last, inner)) = predicates.split_last() else {
            return Ok(candidates);
        };
        if inner.is_empty() {
            return match positional_position(last) {
                Some(position) => Ok(nth_nodes(candidates, position)),
                None => self.apply_predicate(candidates, last),
            };
        }
        let Some((last_inner, first_inner)) = inner.split_last() else {
            return self.apply_predicate(candidates, last);
        };
        let mut kept = candidates;
        for pred in first_inner {
            kept = self.apply_predicate(kept, pred)?;
        }
        match positional_position(last) {
            Some(position) => self.apply_predicate_range(kept, last_inner, position, position),
            None => {
                kept = self.apply_predicate(kept, last_inner)?;
                self.apply_predicate(kept, last)
            }
        }
    }

    /// One predicate over the whole of `candidates`.
    fn apply_predicate(&mut self, candidates: Vec<NodeRef>, pred: &Expr) -> Result<Vec<NodeRef>> {
        self.apply_predicate_range(candidates, pred, 1, isize::MAX)
    }

    /// One predicate as `xmlXPathNodeSetFilter()` applies it: each node with its position in
    /// the whole of `candidates`, keeping the passing nodes from the `min`-th to the `max`-th
    /// only, and stopping after the `max`-th. Nothing is evaluated when there are fewer than
    /// `min` nodes.
    fn apply_predicate_range(
        &mut self,
        candidates: Vec<NodeRef>,
        pred: &Expr,
        min: isize,
        max: isize,
    ) -> Result<Vec<NodeRef>> {
        let size = candidates.len();
        if size == 0 || (size as isize) < min {
            return Ok(Vec::new());
        }
        let mut kept = Vec::new();
        let mut passing = 1;
        for (idx, candidate) in candidates.into_iter().enumerate() {
            let val = self.eval_expr(pred, candidate, idx + 1, size)?;
            if self.predicate_holds(&val, idx + 1) {
                if passing >= min && passing <= max {
                    kept.push(candidate);
                }
                if passing == max {
                    break;
                }
                passing += 1;
            }
        }
        Ok(kept)
    }

    fn select_axis(&mut self, ctx: NodeRef, axis: Axis, test: &NodeTest) -> Result<Vec<NodeRef>> {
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
                        let attr_ref = NodeRef::Attribute {
                            owner: id,
                            index: idx,
                        };
                        if self.matches_node_test(attr_ref, axis, test) {
                            out.push(attr_ref);
                        }
                    }
                }
            }
            Axis::Namespace => {
                // Only an element has namespaces; a namespace node lies between it and its attributes.
                if let NodeRef::Node(id) = ctx
                    && self.doc.element(id).is_some()
                {
                    // Each namespace the axis gives the element is a step, as each node the
                    // `descendant` axis gives is: a document of many namespaces cannot cost
                    // more than the budget.
                    for index in 0..self.doc.namespaces_in_scope(id).len() {
                        self.tick()?;
                        let namespace = NodeRef::Namespace { owner: id, index };
                        if self.matches_node_test(namespace, axis, test) {
                            out.push(namespace);
                        }
                    }
                }
            }
            Axis::Parent => {
                let parent = match ctx {
                    NodeRef::Node(id) => self.doc.parent(id),
                    NodeRef::Attribute { owner, .. } | NodeRef::Namespace { owner, .. } => Some(owner),
                };
                if let Some(p) = parent {
                    let nr = NodeRef::Node(p);
                    if self.matches_node_test(nr, axis, test) {
                        out.push(nr);
                    }
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                // An attribute or a namespace comes after its owner, which is where its ancestors
                // start; `ancestor-or-self` has the node itself at the end.
                let (mut cur, itself_last) = match ctx {
                    NodeRef::Node(id) => {
                        if axis == Axis::AncestorOrSelf {
                            (Some(id), false)
                        } else {
                            (self.doc.parent(id), false)
                        }
                    }
                    NodeRef::Attribute { owner, .. } | NodeRef::Namespace { owner, .. } => {
                        (Some(owner), axis == Axis::AncestorOrSelf)
                    }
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
                if itself_last && self.matches_node_test(ctx, axis, test) {
                    rev.push(ctx);
                }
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
                // An attribute or a namespace has no descendants: it is its own `descendant-or-self`.
                if !matches!(ctx, NodeRef::Node(_)) {
                    if axis == Axis::DescendantOrSelf && self.matches_node_test(ctx, axis, test) {
                        out.push(ctx);
                    }
                } else if let NodeRef::Node(id) = ctx {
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
            // From an attribute or a namespace, PHP takes what follows or precedes its owner.
            Axis::Following | Axis::Preceding => {
                let ctx = match ctx {
                    NodeRef::Attribute { owner, .. } | NodeRef::Namespace { owner, .. } => {
                        NodeRef::Node(owner)
                    }
                    node => node,
                };
                self.select_document_order_axis(ctx, axis, test, &mut out)?;
            }
        }
        Ok(out)
    }

    /// The `following` and `preceding` axes of a document node.
    fn select_document_order_axis(
        &mut self,
        ctx: NodeRef,
        axis: Axis,
        test: &NodeTest,
        out: &mut Vec<NodeRef>,
    ) -> Result<()> {
        match axis {
            Axis::Following => {
                if let NodeRef::Node(id) = ctx {
                    let mut cur = Some(id);
                    while let Some(node_id) = cur {
                        if let Some(parent) = self.doc.parent(node_id)
                            && let Some(pnode) = self.doc.node(parent)
                            && let Some(pos) = pnode.children.iter().position(|&c| c == node_id)
                        {
                            for &sib in &pnode.children[pos + 1..] {
                                self.collect_subtree(sib, axis, test, out)?;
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
            _ => {}
        }
        Ok(())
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
            // A namespace node's name is its prefix. Only the `namespace` axis has it as its
            // principal node type, so `*` and a name match it there only; any axis takes `node()`.
            NodeRef::Namespace { owner, index } => match test {
                NodeTest::Node => true,
                NodeTest::Any if axis == Axis::Namespace => true,
                NodeTest::Name { prefix: None, local } if axis == Axis::Namespace => self
                    .doc
                    .namespaces_in_scope(owner)
                    .get(index)
                    .is_some_and(|(listed, _)| *listed == Some(local.as_str())),
                NodeTest::Any
                | NodeTest::Name { .. }
                | NodeTest::PrefixWildcard(_)
                | NodeTest::Text
                | NodeTest::Comment
                | NodeTest::ProcessingInstruction(_) => false,
            },
            // As for a namespace: `*`, `ns:*` and a name match an attribute on the `attribute`
            // axis only, where PHP matches `//a/@x[self::*]` with nothing.
            NodeRef::Attribute { owner, index } => {
                let Some(el) = self.doc.element(owner) else {
                    return false;
                };
                let Some(attr) = el.attrs.get(index) else {
                    return false;
                };
                match test {
                    NodeTest::Node => true,
                    NodeTest::Any if axis == Axis::Attribute => true,
                    NodeTest::PrefixWildcard(prefix) if axis == Axis::Attribute => {
                        let expected_ns = self.resolve_prefix(prefix);
                        expected_ns.is_some() && attr.namespace_uri.as_deref() == expected_ns
                    }
                    NodeTest::Name { prefix, local } if axis == Axis::Attribute => {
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
                    NodeTest::Any
                    | NodeTest::PrefixWildcard(_)
                    | NodeTest::Name { .. }
                    | NodeTest::Text
                    | NodeTest::Comment
                    | NodeTest::ProcessingInstruction(_) => false,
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
            return Some(crate::dom::arena::XML_NAMESPACE_URI);
        }
        self.namespaces.get(prefix).map(String::as_str)
    }

    fn string_value_of(&self, nr: NodeRef) -> String {
        match nr {
            NodeRef::Node(id) => self.doc.text_content(id),
            // The string-value of a namespace node is its URI.
            NodeRef::Namespace { .. } => nr.value(self.doc),
            NodeRef::Attribute { owner, index } => self
                .doc
                .element(owner)
                .and_then(|el| el.attrs.get(index))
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
            (XPathValue::NodeSet(l), XPathValue::NodeSet(r)) => self.node_sets_equal(l, r, negate),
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

    /// Whether the string value of a node of one set equals that of a node of the other, or
    /// differs from it with `differ`. Each value is read once: the sets are not read pair by pair.
    fn node_sets_equal(&self, left: &[NodeRef], right: &[NodeRef], differ: bool) -> bool {
        if left.is_empty() || right.is_empty() {
            return false;
        }
        let first = self.string_value_of(left[0]);
        let one_value = |nodes: &[NodeRef]| nodes.iter().all(|node| self.string_value_of(*node) == first);
        // Two values differ unless every value of both sets is the same one.
        if differ {
            return !(one_value(left) && one_value(right));
        }
        let mut values: HashSet<String> = HashSet::with_capacity(left.len());
        for node in left {
            values.insert(self.string_value_of(*node));
        }
        right
            .iter()
            .any(|node| values.contains(&self.string_value_of(*node)))
    }

    /// Whether the number of a node of one set compares with that of a node of the other set:
    /// `<` and `<=` ask whether the least of the left is below the greatest of the right, `>` and
    /// `>=` the other way round. A value that is not a number compares with nothing, and so does
    /// a set that holds no number: its bounds are not the infinities a number can be.
    fn node_sets_ordered(&self, left: &[NodeRef], right: &[NodeRef], op: BinaryOp) -> bool {
        let least_and_most = |nodes: &[NodeRef]| -> Option<(f64, f64)> {
            let (mut least, mut most) = (f64::INFINITY, f64::NEG_INFINITY);
            let mut any = false;
            for node in nodes {
                let value = parse_xpath_number(&self.string_value_of(*node));
                if !value.is_nan() {
                    least = least.min(value);
                    most = most.max(value);
                    any = true;
                }
            }
            any.then_some((least, most))
        };
        let Some((l_least, l_most)) = least_and_most(left) else {
            return false;
        };
        let Some((r_least, r_most)) = least_and_most(right) else {
            return false;
        };
        match op {
            BinaryOp::Lt => l_least < r_most,
            BinaryOp::Le => l_least <= r_most,
            BinaryOp::Gt => l_most > r_least,
            BinaryOp::Ge => l_most >= r_least,
            _ => false,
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
        let cmp_bool = |a: bool, b: bool| match op {
            BinaryOp::Lt => !a && b,
            BinaryOp::Le => a <= b,
            BinaryOp::Gt => a && !b,
            BinaryOp::Ge => a >= b,
            _ => false,
        };
        match (left, right) {
            (XPathValue::NodeSet(l), XPathValue::NodeSet(r)) => self.node_sets_ordered(l, r, op),
            // Next to a node-set a boolean stays one: both sides are compared as booleans.
            (XPathValue::NodeSet(_), XPathValue::Boolean(_))
            | (XPathValue::Boolean(_), XPathValue::NodeSet(_)) => {
                cmp_bool(self.to_bool(left), self.to_bool(right))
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
        // libxml2 counts the arguments before it evaluates any of them.
        let (min_args, max_args) = match name {
            "last" | "position" | "true" | "false" => (0, Some(0)),
            "count" | "id" | "boolean" | "not" | "lang" | "sum" | "floor" | "ceiling" | "round" => {
                (1, Some(1))
            }
            "local-name" | "namespace-uri" | "name" | "string" | "string-length" | "normalize-space"
            | "number" => (0, Some(1)),
            "starts-with" | "contains" | "substring-before" | "substring-after" => (2, Some(2)),
            "translate" => (3, Some(3)),
            "substring" => (2, Some(3)),
            "concat" => (2, None),
            _ => return Err(Error::XPathSyntax(format!("Unknown XPath function '{name}()'."))),
        };
        if args.len() < min_args || max_args.is_some_and(|max| args.len() > max) {
            return Err(Error::XPathSyntax(INVALID_ARITY.to_owned()));
        }

        let mut evaluated = Vec::with_capacity(args.len());
        for arg in args {
            evaluated.push(self.eval_expr(arg, node, pos, size)?);
        }

        match name {
            "last" => {
                if size == 0 {
                    return Err(Error::XPathSyntax(INVALID_CONTEXT_SIZE.to_owned()));
                }
                Ok(XPathValue::Number(size as f64))
            }
            "position" => {
                if pos == 0 {
                    return Err(Error::XPathSyntax(INVALID_CONTEXT_POSITION.to_owned()));
                }
                Ok(XPathValue::Number(pos as f64))
            }
            "count" => match evaluated.first() {
                Some(XPathValue::NodeSet(ns)) => Ok(XPathValue::Number(ns.len() as f64)),
                _ => Err(Error::XPathSyntax(INVALID_TYPE.to_owned())),
            },
            "id" => {
                // Only attributes libxml2 registered as IDs are found, which without a DTD are
                // the `xml:id` attributes.
                let idrefs: Vec<String> = match evaluated.first() {
                    Some(XPathValue::NodeSet(ns)) => ns.iter().map(|nr| self.string_value_of(*nr)).collect(),
                    Some(other) => vec![self.to_string(other)],
                    None => unreachable!("id() takes one argument"),
                };
                let mut found = Vec::new();
                for value in &idrefs {
                    let mut ids = value.split(XML_BLANKS).filter(|id| !id.is_empty());
                    // libxml2 2.9 drops the first ID when the value starts with a blank.
                    if value.starts_with(XML_BLANKS) {
                        ids.next();
                    }
                    for id in ids {
                        // The sort and the dedupe below leave each node once.
                        found.extend(self.doc.get_element_by_xml_id(id).map(NodeRef::Node));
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
                    Some(NodeRef::Attribute { owner, index }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(index))
                        .map(|a| a.local_name.clone())
                        .unwrap_or_default(),
                    // A namespace node's local name is its prefix.
                    Some(NodeRef::Namespace { .. }) => target
                        .map(|namespace| namespace.node_name(self.doc).to_owned())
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
                    Some(NodeRef::Attribute { owner, index }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(index))
                        .and_then(|a| a.namespace_uri.clone())
                        .unwrap_or_default(),
                    // A namespace node has no namespace.
                    Some(NodeRef::Namespace { .. }) | None => String::new(),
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
                    Some(NodeRef::Attribute { owner, index }) => self
                        .doc
                        .element(owner)
                        .and_then(|e| e.attrs.get(index))
                        .map(|a| a.name.clone())
                        .unwrap_or_default(),
                    Some(NodeRef::Namespace { .. }) => target
                        .map(|namespace| namespace.node_name(self.doc).to_owned())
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
                // PHP looks for `xml:lang` from the element that owns an attribute node, and
                // finds nothing from a namespace node.
                let mut cur = match node {
                    NodeRef::Node(id) => Some(id),
                    NodeRef::Attribute { owner, .. } => Some(owner),
                    NodeRef::Namespace { .. } => None,
                };
                let mut matched = false;
                while let Some(id) = cur {
                    // XPath reads the `xml:lang` attribute only.
                    if let Some(el) = self.doc.element(id)
                        && let Some(lang) = el.get_attr("xml:lang")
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
                _ => Err(Error::XPathSyntax(INVALID_TYPE.to_owned())),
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
            Some(_) => Err(Error::XPathSyntax(INVALID_TYPE.to_owned())),
        }
    }
}

/// Reads a string as an XPath number the way libxml2 does (`xmlXPathStringEvalNumber`), which is
/// what `number()`, a comparison with a number and arithmetic on a string rely on.
///
/// The grammar is optional blanks, an optional `-`, digits, an optional fraction, an optional
/// exponent and optional blanks; anything else is `NaN`. The value is built the way libxml2 builds
/// it, which is not always the nearest double: the integer part as an `int` when it has fewer than
/// eight digits and digit by digit in double arithmetic otherwise, the first 20 fraction digits as
/// a whole divided by a power of ten, and the exponent as a final multiplication by a power of
/// ten. This is how results agree with PHP's.
pub(crate) fn parse_xpath_number(s: &str) -> f64 {
    let b = s.as_bytes();
    let len = b.len();
    let blank = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r');
    let mut i = 0usize;
    while i < len && blank(b[i]) {
        i += 1;
    }
    if i == len || (b[i] != b'.' && !b[i].is_ascii_digit() && b[i] != b'-') {
        return f64::NAN;
    }
    let negative = b[i] == b'-';
    if negative {
        i += 1;
    }

    let digits_start = i;
    let mut integer = 0i32;
    while i < len && b[i].is_ascii_digit() {
        // libxml2 sums the digits in an `int` and lets long numbers wrap.
        integer = integer.wrapping_mul(10).wrapping_add(i32::from(b[i] - b'0'));
        i += 1;
    }
    let digits = i - digits_start;
    // Eight digits or more are read again as a double, digit by digit.
    let mut ret = f64::from(integer);
    if digits >= 8 {
        ret = b[digits_start..i]
            .iter()
            .fold(0.0, |acc, &digit| acc * 10.0 + f64::from(digit - b'0'));
    }

    if i < len && b[i] == b'.' {
        i += 1;
        // A point with neither integer digits nor a digit after it is not a number.
        if digits == 0 && (i == len || !b[i].is_ascii_digit()) {
            return f64::NAN;
        }
        let mut frac = 0u32;
        let mut fraction = 0.0f64;
        while i < len && b[i] == b'0' {
            frac += 1;
            i += 1;
        }
        // Only the first 20 digits after the leading zeros count.
        let max = frac + 20;
        while i < len && b[i].is_ascii_digit() && frac < max {
            fraction = fraction * 10.0 + f64::from(b[i] - b'0');
            frac += 1;
            i += 1;
        }
        fraction /= 10f64.powf(f64::from(frac));
        ret += fraction;
        while i < len && b[i].is_ascii_digit() {
            i += 1;
        }
    }

    let mut exponent = 0i32;
    let mut exponent_negative = false;
    if i < len && matches!(b[i], b'e' | b'E') {
        i += 1;
        if i < len && b[i] == b'-' {
            exponent_negative = true;
            i += 1;
        } else if i < len && b[i] == b'+' {
            i += 1;
        }
        while i < len && b[i].is_ascii_digit() {
            if exponent < 1_000_000 {
                exponent = exponent * 10 + i32::from(b[i] - b'0');
            }
            i += 1;
        }
    }

    while i < len && blank(b[i]) {
        i += 1;
    }
    if i != len {
        return f64::NAN;
    }
    if negative {
        ret = -ret;
    }
    if exponent_negative {
        exponent = -exponent;
    }
    ret * 10f64.powf(f64::from(exponent))
}

/// Writes a number as an XPath string the way libxml2 does (`xmlXPathFormatNumber`), which is what
/// `string()`, comparisons with strings and the string value of a result rely on.
///
/// An integer that fits an `i32` is written plainly. Otherwise libxml2 keeps 15 significant digits:
/// in scientific notation above `1e9` and below `1e-5`, with at least two exponent digits, and in
/// plain notation in between, with trailing zeros dropped in both.
pub(crate) fn format_xpath_number(n: f64) -> String {
    if n == 0.0 {
        return "0".to_owned();
    }
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n < 0.0 { "-Infinity" } else { "Infinity" }.to_owned();
    }
    if n > f64::from(i32::MIN) && n < f64::from(i32::MAX) && n == f64::from(n as i32) {
        return (n as i32).to_string();
    }

    let abs = n.abs();
    if abs > 1e9 || abs < 1e-5 {
        // `"%*.*e"` with 14 digits after the point: 1.23456789012346e+09, zeros dropped.
        let scientific = format!("{n:.14e}");
        let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exponent: i32 = exponent.parse().unwrap_or(0);
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exponent.abs());
    }

    // `"%0.*f"`: 14 significant digits above 9, one more per missing leading digit below 1.
    let integer_place = abs.log10() as i32;
    let fraction_place = if integer_place > 0 {
        14 - integer_place
    } else {
        15 - integer_place
    };
    format!("{n:.*}", fraction_place.max(0) as usize)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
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

#[cfg(test)]
mod tests {
    use crate::xpath::parser::parse_xpath;
    use crate::{Crawler, Error, EvalResult, Limits, ScalarValue};

    fn html(content: &str) -> Crawler {
        Crawler::from_html(content, None, None).expect("the HTML parses")
    }

    fn scalars(crawler: &Crawler, xpath: &str) -> Vec<ScalarValue> {
        let EvalResult::Scalars(values) = crawler.evaluate(xpath).expect("the expression is valid") else {
            panic!("`{xpath}` gives nodes");
        };
        values
    }

    fn number(crawler: &Crawler, xpath: &str) -> f64 {
        match scalars(crawler, xpath).as_slice() {
            [ScalarValue::Number(number)] => *number,
            values => panic!("`{xpath}` gives {values:?}"),
        }
    }

    fn string(crawler: &Crawler, xpath: &str) -> String {
        match scalars(crawler, xpath).as_slice() {
            [ScalarValue::String(string)] => string.clone(),
            values => panic!("`{xpath}` gives {values:?}"),
        }
    }

    fn listed(crawler: &Crawler, xpath: &str, what: impl Fn(&Crawler) -> String) -> Vec<String> {
        let EvalResult::Nodes(nodes) = crawler.evaluate(xpath).expect("the expression is valid") else {
            panic!("`{xpath}` gives scalars");
        };
        nodes.each(|node, _| what(&node))
    }

    fn names(crawler: &Crawler, xpath: &str) -> Vec<String> {
        listed(crawler, xpath, |node| node.node_name().expect("a node name"))
    }

    fn texts(crawler: &Crawler, xpath: &str) -> Vec<String> {
        listed(crawler, xpath, |node| node.text(false).expect("a text"))
    }

    fn is_value_error(crawler: &Crawler, xpath: &str) -> bool {
        matches!(crawler.evaluate(xpath), Err(Error::XPathSyntax(message)) if message.contains("Invalid type"))
    }

    const FIVE_P: &str = "<html><body><p class=\"x\">p1</p><p>p2</p><p class=\"x\">p3</p><p>p4</p><p class=\"x\">p5</p></body></html>";

    /// Two node-sets compare, for `=`, `!=`, `<`, `<=`, `>` and `>=`, as libxml2 compares them:
    /// by whether some node of one and some node of the other compare so, a value that is no
    /// number comparing with nothing. The answers are PHP 8.5's.
    #[test]
    fn node_sets_compare_as_libxml2_compares_them() {
        let crawler = Crawler::from_xml(r#"<r><a>1</a><a>x</a><b>2</b><b>y</b><c/></r>"#, None, None)
            .expect("the XML parses");
        for (xpath, want) in [
            ("//a = //b", false),
            ("//a != //b", true),
            ("//a[1] != //b[2]", true),
            ("//a[1] != //a[1]", false),
            ("//a = //a", true),
            ("//c = //a", false),
            ("//c != //a", true),
            ("//a != //a", true),
            ("//a < //b", true),
            ("//a < //b[2]", false),
            ("//b > //a", true),
            ("//b[2] >= //a", false),
            ("//a[2] <= //b", false),
            ("//a <= //b", true),
            ("//a >= //b", false),
            ("//b >= //a", true),
            ("//b <= //a", false),
            ("//c < //a", false),
            ("//c > //a", false),
            ("//z = //a", false),
            ("//z != //a", false),
            ("//z < //a", false),
            ("//a = //z", false),
            ("//a > //z", false),
            ("//a != //z", false),
        ] {
            assert_eq!(
                scalars(&crawler, xpath),
                vec![ScalarValue::Boolean(want)],
                "{xpath}"
            );
        }

        // A set that holds no number compares with nothing, where a number too large to be one
        // is an infinity that compares: `b` is 400 nines and `m` as many with a minus.
        let nines = "9".repeat(400);
        let numbers = Crawler::from_xml(
            &format!(r#"<r><n>a</n><n>b</n><b>{nines}</b><m>-{nines}</m></r>"#),
            None,
            None,
        )
        .expect("the XML parses");
        for (xpath, want) in [
            ("//n <= //b", false),
            ("//n >= //m", false),
            ("//b >= //n", false),
            ("//m <= //n", false),
            ("//n < //b", false),
            ("//n > //m", false),
            ("//b > //n", false),
            ("//m < //n", false),
            ("//b <= //b", true),
            ("//b >= //m", true),
            ("//m <= //b", true),
            ("//m >= //m", true),
            ("//b < //b", false),
            ("//n <= //n", false),
            ("//b = //b", true),
            ("//m != //b", true),
        ] {
            assert_eq!(
                scalars(&numbers, xpath),
                vec![ScalarValue::Boolean(want)],
                "{xpath}"
            );
        }
    }

    /// A last predicate that is an integer literal takes the n-th of the nodes the predicates
    /// before it keep; before it, each predicate counts the nodes it filters.
    #[test]
    fn positional_last_predicate_takes_the_nth_kept() {
        let crawler = html(FIVE_P);
        assert_eq!(texts(&crawler, "//p[@class='x'][2]"), ["p3"]);
        assert_eq!(texts(&crawler, "//p[@class='x'][3]"), ["p5"]);
        assert_eq!(texts(&crawler, "//p[@class='x'][4]"), Vec::<String>::new());
        assert_eq!(texts(&crawler, "//p[2][@class='x']"), Vec::<String>::new());
        assert_eq!(texts(&crawler, "//p[3][@class='x']"), ["p3"]);
        assert_eq!(texts(&crawler, "//p[position() >= 2][2]"), ["p3"]);
        assert_eq!(texts(&crawler, "//p[@class='x'][position() > 1][2]"), ["p5"]);
        assert_eq!(texts(&crawler, "//p[@class='x'][2][1]"), ["p3"]);
        assert_eq!(texts(&crawler, "//p[@class='x'][1][2]"), Vec::<String>::new());
        assert_eq!(texts(&crawler, "//p[2][3]"), Vec::<String>::new());
        assert_eq!(texts(&crawler, "(//p[@class='x'])[2]"), ["p3"]);
        // The literal is positional whatever its notation, but not once it is an expression or a
        // negation, and not with an integer an `int` cannot hold.
        assert_eq!(number(&crawler, "count(//p[@class='x'][1e1])"), 0.0);
        assert_eq!(number(&crawler, "count(//p[@class='x'][2147483647])"), 0.0);
    }

    /// Once fewer than `n` nodes are left for the predicates before a positional last one,
    /// libxml2 evaluates none of them, and the last of them stops after the n-th node it keeps.
    /// The difference shows where a predicate fails for a node: PHP warns there, the port fails.
    #[test]
    fn positional_last_predicate_skips_what_it_does_not_need() {
        let crawler = html("<html><body><p>p1</p><p>p2</p></body></html>");
        assert_eq!(texts(&crawler, "//p[name('x')][3]"), Vec::<String>::new());
        assert_eq!(texts(&crawler, "//p[name('x')][1e1]"), Vec::<String>::new());
        assert!(is_value_error(&crawler, "//p[name('x')][2]"));
        assert!(is_value_error(&crawler, "//p[name('x')][1]"));
        assert!(is_value_error(&crawler, "//p[name('x')][0]"));
        // A predicate that is not last is evaluated for every node, whatever follows it.
        assert!(is_value_error(&crawler, "//p[name('x')][3][@id]"));
        assert!(is_value_error(&crawler, "//p[name('x')][@id][3]"));
        // After `@id` nothing is left for `name('x')`, so that is not evaluated.
        assert_eq!(texts(&crawler, "//p[@id][name('x')][3]"), Vec::<String>::new());
        assert_eq!(
            texts(&crawler, "//p[@id = 'nope'][name('x')][3]"),
            Vec::<String>::new()
        );
        // It stops after the n-th node it keeps: the third `p` is never looked at.
        let three = html("<html><body><p>p1</p><p>p2</p><p>p3</p></body></html>");
        assert_eq!(texts(&three, "//p[position() < 3 or name('x') = ''][2]"), ["p2"]);
        assert!(is_value_error(&three, "//p[position() < 3 or name('x') = ''][3]"));
        // An expression that is not a literal has no such shortcut.
        assert!(is_value_error(&crawler, "//p[name('x')][position() = 3]"));
        assert!(is_value_error(&crawler, "//p[name('x')][1 + 1]"));
        assert!(is_value_error(&crawler, "//p[name('x')][-1]"));
    }

    /// The `namespace` axis lists the `xml` prefix and the default namespace an HTML element
    /// has in scope; a declaration with a prefix is an ordinary attribute there.
    #[test]
    fn namespace_axis_of_html_elements() {
        let crawler = html(
            "<html><body><div xmlns=\"urn:d\" xmlns:b=\"urn:b\"><p xmlns=\"urn:p\">t</p></div><q/></body></html>",
        );
        assert_eq!(number(&crawler, "count(//div/namespace::*)"), 2.0);
        assert_eq!(string(&crawler, "name(//div/namespace::*[1])"), "xml");
        assert_eq!(
            string(&crawler, "string(//div/namespace::*[1])"),
            crate::dom::arena::XML_NAMESPACE_URI
        );
        assert_eq!(string(&crawler, "local-name(//div/namespace::*[2])"), "");
        assert_eq!(string(&crawler, "namespace-uri(//div/namespace::*[2])"), "");
        assert_eq!(string(&crawler, "string(//div/namespace::*[2])"), "urn:d");
        assert_eq!(number(&crawler, "count(//p/namespace::*)"), 2.0);
        assert_eq!(string(&crawler, "string(//p/namespace::*[2])"), "urn:p");
        assert_eq!(number(&crawler, "count(//q/namespace::*)"), 1.0);
        assert_eq!(number(&crawler, "count(//div/namespace::xml)"), 1.0);
        assert_eq!(number(&crawler, "count(//div/namespace::node())"), 2.0);
        assert_eq!(number(&crawler, "count(//div/namespace::b)"), 0.0);
        assert_eq!(number(&crawler, "count(//div/namespace::text())"), 0.0);
        assert_eq!(number(&crawler, "count(//*[namespace::*])"), 6.0);
        assert_eq!(number(&crawler, "count(//*[count(namespace::*) = 2])"), 2.0);
        // Only an element has namespaces.
        assert_eq!(number(&crawler, "count(//text()/namespace::*)"), 0.0);
        assert_eq!(number(&crawler, "count(//@xmlns/namespace::*)"), 0.0);
        assert_eq!(number(&crawler, "count(/namespace::*)"), 0.0);
    }

    /// PHP's crawler gives no node for a namespace node, so neither does the port: they count in
    /// an expression and are left out of its node-set.
    #[test]
    fn namespace_nodes_take_part_in_an_expression_only() {
        let crawler = html("<html><body><div xmlns=\"urn:d\"><p>t</p></div></body></html>");
        assert_eq!(names(&crawler, "//div/namespace::*"), Vec::<String>::new());
        assert_eq!(names(&crawler, "//p | //div/namespace::*"), ["p"]);
        assert_eq!(names(&crawler, "//div/namespace::*/.."), ["div"]);
        assert_eq!(
            names(&crawler, "//*[namespace::d = 'urn:d']"),
            Vec::<String>::new()
        );
    }

    /// The order of `xmlGetNsList()`: `xml` first, each ancestor's declarations from the last to
    /// the first, and a redeclared prefix last.
    #[test]
    fn namespace_axis_orders_declarations_as_libxml2() {
        let xml = Crawler::from_xml(
            "<?xml version=\"1.0\"?><r xmlns=\"urn:d\" xmlns:q=\"urn:q\"><a xmlns:z=\"urn:z\" xmlns:q=\"urn:q2\" xmlns=\"urn:d2\"/><b xmlns=\"\"><c xmlns:h=\"urn:h\"/></b></r>",
            None,
            None,
        )
        .expect("the XML parses");
        assert_eq!(number(&xml, "count(//*/namespace::*)"), 14.0);
        let listed = |path: &str| {
            (1..=5)
                .map(|index| format!("{path}/namespace::*[{index}]"))
                .filter(|expression| number(&xml, &format!("count({expression})")) == 1.0)
                .map(|expression| {
                    format!(
                        "{}={}",
                        string(&xml, &format!("name({expression})")),
                        string(&xml, &format!("string({expression})"))
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listed("/*"),
            ["xml=http://www.w3.org/XML/1998/namespace", "q=urn:q", "=urn:d"]
        );
        assert_eq!(
            listed("/*/*[local-name()='a']"),
            [
                "xml=http://www.w3.org/XML/1998/namespace",
                "=urn:d2",
                "q=urn:q2",
                "z=urn:z"
            ]
        );
        // The empty default namespace of `b` takes the place of the outer one, after `q`.
        assert_eq!(
            listed("/*/*[local-name()='b']"),
            ["xml=http://www.w3.org/XML/1998/namespace", "q=urn:q", "="]
        );
        assert_eq!(
            listed("/*/*[local-name()='b']/*[local-name()='c']"),
            [
                "xml=http://www.w3.org/XML/1998/namespace",
                "q=urn:q",
                "=",
                "h=urn:h"
            ]
        );
        assert_eq!(number(&xml, "count(//*[namespace::z])"), 1.0);
        assert_eq!(number(&xml, "count(/*[namespace::q][namespace::xml])"), 1.0);
    }

    /// `xmlns=""` ends the default namespace: an element under it has none, so a name without a
    /// prefix matches it, as libxml2 answers.
    #[test]
    fn a_name_without_prefix_matches_an_element_that_ends_the_default_namespace() {
        let xml = Crawler::from_xml(
            "<?xml version=\"1.0\"?><r xmlns=\"urn:d\" xmlns:q=\"urn:q\"><a xmlns=\"\"><z>t</z></a><b xmlns=\"urn:d\"/></r>",
            None,
            None,
        )
        .expect("the XML parses");
        assert_eq!(number(&xml, "count(//a)"), 1.0);
        assert_eq!(number(&xml, "count(//z)"), 1.0);
        assert_eq!(number(&xml, "count(//r | //b)"), 0.0);
        // The empty declaration takes the place of the default namespace in the element's list,
        // after `xml` and `q`.
        assert_eq!(number(&xml, "count(//a/namespace::*)"), 3.0);
        assert_eq!(string(&xml, "local-name((//a/namespace::*)[2])"), "q");
        assert_eq!(string(&xml, "string((//a/namespace::*)[3])"), "");
        assert_eq!(names(&xml, "//z/.."), ["a"]);
    }

    /// libxml2 2.9.14 reads three malformed expressions silently: a function call without its `)`
    /// at the end of an expression as the call without arguments (`string(` gives the document's
    /// text), a trailing `|` as if it were not there, and a step without a node test as an empty
    /// one (`///p` finds the `p`s). The port refuses what is not XPath 1.0.
    #[test]
    fn malformed_expressions_libxml2_reads_are_errors() {
        let crawler = html("<html><body><p>a</p></body></html>");
        for expression in ["string(", "-string(", "false(", "//p|", "///p", "name(///p)"] {
            assert!(
                matches!(crawler.evaluate(expression), Err(Error::XPathSyntax(_))),
                "{expression}"
            );
        }
    }

    /// libxml2 2.9.14 refuses an absolute location path whose first name is not ASCII once it is
    /// part of a larger expression: for a root `<é>`, `count(/é)`, `string(/é/p[1])` and
    /// `count(//p[/é])` answer `false` in PHP, where the bare path `/é` works. The port evaluates
    /// them, as XPath 1.0 reads them.
    #[test]
    fn an_absolute_path_can_start_with_a_non_ascii_name() {
        let crawler = Crawler::from_xml("<?xml version=\"1.0\"?><é><p>a</p><p>b</p></é>", None, None)
            .expect("the XML parses");
        assert_eq!(names(&crawler, "/é"), ["é"]);
        assert_eq!(number(&crawler, "count(/é)"), 1.0);
        assert_eq!(number(&crawler, "count(/é/p)"), 2.0);
        assert_eq!(number(&crawler, "count(//p[/é])"), 2.0);
        assert_eq!(number(&crawler, "count(//p[not(/é)])"), 0.0);
        assert_eq!(string(&crawler, "string(/é/p[1])"), "a");
    }

    /// After a value, `*` multiplies, so a name after it is a node test, `div` and `and`
    /// included; and where an operator can stand, libxml2 reads `and`, `or`, `div` and `mod`
    /// from the first two or three characters of a name.
    #[test]
    fn operator_names_after_a_value_follow_libxml2() {
        let crawler = html(
            "<html><body><a id=\"x\">1</a><div>2</div><div>3</div><and>7</and><mod>9</mod></body></html>",
        );
        assert_eq!(number(&crawler, "//*[@id]*(/html/body/div[1])"), 2.0);
        assert_eq!(number(&crawler, "//*[@id]*(/html/body/and)"), 7.0);
        assert_eq!(number(&crawler, "//*[@id] * (/html/body/mod[1])"), 9.0);
        assert!(number(&crawler, "//*[@id]*(/html/body/or)").is_nan());
        assert_eq!(
            number(&crawler, "//*[@id]*(/html/body/mod[1])*(/html/body/div[2])"),
            27.0
        );
        assert_eq!(number(&crawler, "2 * 3div 2"), 3.0);
        assert!(number(&crawler, "2 divx").is_nan());
        assert!(number(&crawler, "//*[@id] divmod").is_nan());
        assert!(number(&crawler, "//*[@id]*divmod").is_nan());
        assert_eq!(
            scalars(&crawler, "//*[@id]or(.//mod)"),
            [ScalarValue::Boolean(true)]
        );
        assert_eq!(scalars(&crawler, "//*[@id] andor"), [ScalarValue::Boolean(false)]);
        // A `*` at the start of a step is a node test, so `div` after it is the operator.
        assert_eq!(number(&crawler, "count(//body/*) div 2"), 2.5);
        assert!(is_value_error(&crawler, "count(//body/* div 2)"));
    }

    /// After a predicate on the context nodes, libxml2 2.9.14 lists the `namespace` nodes it
    /// collected from the last context node first: for `<div xmlns="urn:d"><p>t</p></div><p>u</p>`,
    /// `string(//p[1]/namespace::*[last()])` is the `xml` namespace in PHP. The port keeps the
    /// document order, where XPath 1.0 takes the first node: the default namespace.
    #[test]
    fn namespace_nodes_keep_their_document_order() {
        let crawler = html("<html><body><div xmlns=\"urn:d\"><p>t</p></div><p>u</p></body></html>");
        assert_eq!(number(&crawler, "count(//p[1]/namespace::*[last()])"), 2.0);
        assert_eq!(string(&crawler, "string(//p[1]/namespace::*[last()])"), "urn:d");
        assert_eq!(string(&crawler, "local-name(//p[1]/namespace::*[last()])"), "");
        // Without the predicate on the `p`s, libxml2 keeps the document order too.
        assert_eq!(string(&crawler, "string(//p/namespace::*[last()])"), "urn:d");
    }

    /// An expression that reads nothing of its context node answers the same for every node of a
    /// selection, so the port evaluates it once. PHP's libxml2 has no step budget; without this a
    /// predicate such as `[//th[contains(., 'Total')]]`, read again for every cell of a table,
    /// spends the port's on a page of a thousand elements.
    #[test]
    fn a_context_free_predicate_is_evaluated_once() {
        let head = (0..10)
            .map(|column| format!("<th>h{column}</th>"))
            .collect::<String>();
        let body = (0..100)
            .map(|row| {
                let cells = (0..10)
                    .map(|column| format!("<td class=\"c{column}\">{row}.{column}</td>"))
                    .collect::<String>();
                let total = if row == 50 { "<th>Total</th>" } else { "" };
                format!("<tr>{cells}{total}</tr>")
            })
            .collect::<String>();
        let html = format!(
            "<html><head><meta name=\"viewport\" content=\"w\"></head><body><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></body></html>"
        );
        let mut crawler = Crawler::new(None, None).with_limits(Limits::new().with_max_xpath_steps(20_000));
        crawler.add_html_content(&html, "UTF-8").expect("the HTML parses");
        for (expression, expected) in [
            ("count(//td[//th[contains(., 'Total')]])", 1000.0),
            ("count(//td[(//th)[1] = 'h0'])", 1000.0),
            ("count(//td[//meta/@name = 'viewport'])", 1000.0),
            ("count(//td[not(//th[contains(., 'Nope')])])", 1000.0),
            ("count(//td[lang('en')])", 0.0),
        ] {
            assert_eq!(number(&crawler, expression), expected, "{expression}");
        }
    }

    /// What reads nothing of its context: literals, absolute paths and filter expressions, and
    /// what is built from those with functions that take their argument explicitly.
    #[test]
    fn what_reads_nothing_of_its_context() {
        let context_free = |expression: &str| {
            parse_xpath(expression, &Limits::new())
                .expect("the expression parses")
                .is_context_free()
        };
        for expression in [
            "1",
            "'x'",
            "//a",
            "//a[2]",
            "//a[.//b]",
            "//a[parent::x][1]",
            "(//a)[2]",
            "//a[1]/@href",
            "count(//a)",
            "//a/@href = 'x'",
            "-count(//a)",
            "1 + count(//a)",
            "//a | //b",
            "not(//a)",
            "id('x')",
            "name(//a)",
            "string((//a)[last()])",
            "true()",
            "contains(//title, 'x')",
            "string-length(//title)",
        ] {
            assert!(context_free(expression), "{expression}");
        }
        // Every function of XPath 1.0 whose argument is optional reads the context without it.
        for name in [
            "id",
            "lang",
            "local-name",
            "namespace-uri",
            "name",
            "normalize-space",
            "number",
            "string",
            "string-length",
            "position",
            "last",
        ] {
            assert!(!context_free(&format!("{name}()")), "{name}()");
        }
        for expression in [
            ".",
            ".//a",
            "@href",
            "..",
            "position()",
            "last()",
            "string()",
            "name()",
            "normalize-space()",
            "id()",
            "lang('en')",
            "lang(//h/@lang)",
            "not(string-length())",
            "1 * string-length()",
            "count(.//a)",
            ".[//a]",
            "1 = position()",
            "count(@*)",
            "number(..)",
            "contains(., //title)",
            "(.)[1]",
            "sum(.)",
        ] {
            assert!(!context_free(expression), "{expression}");
        }
    }

    /// An attribute has its owner for a parent, so the axes around the owner start there. `*` and
    /// a name match an attribute on the attribute axis only.
    #[test]
    fn attribute_nodes_have_their_owner_around_them() {
        let crawler = html("<html><body><a href=\"/x\">l</a><p title=\"t\">p</p><b/></body></html>");
        assert_eq!(
            names(&crawler, "//a/@href/ancestor-or-self::node()"),
            ["html", "body", "a", "href"]
        );
        assert_eq!(names(&crawler, "//a/@href/ancestor::*"), ["html", "body", "a"]);
        assert_eq!(number(&crawler, "count(//a/@href/..)"), 1.0);
        assert_eq!(number(&crawler, "count(//a/@href[self::*])"), 0.0);
        assert_eq!(number(&crawler, "count(//a/@href[self::href])"), 0.0);
        assert_eq!(number(&crawler, "count(//a/@href[self::node()])"), 1.0);
        assert_eq!(
            number(&crawler, "count(//a/@href/descendant-or-self::node())"),
            1.0
        );
        assert_eq!(number(&crawler, "count(//a/@href/descendant::*)"), 0.0);
        assert_eq!(names(&crawler, "//a/@href/following::*"), ["p", "b"]);
        assert_eq!(names(&crawler, "//p/@title/preceding::*"), ["head", "a"]);
        assert_eq!(number(&crawler, "count(//a/@href/following-sibling::*)"), 0.0);
        assert_eq!(number(&crawler, "count(//a/@x/ancestor-or-self::node())"), 0.0);
    }

    /// A control character that XML does not allow outside a literal makes the expression one
    /// libxml2 refuses: PHP warns there, the port fails.
    #[test]
    fn control_characters_stop_an_expression() {
        let crawler = html("<html><body><p>a</p></body></html>");
        for expression in [
            "'a\u{1}b'",
            "'a\u{b}b'",
            "'a\u{c}b'",
            "//p['\u{c}']",
            "*\u{c}",
            "*\u{b}",
            "1 \u{c} + 1",
            "count(//p)\u{c}",
            "//p[1 \u{1} + 1]",
            "//p['a\u{c}b' = 'a\u{c}b']",
        ] {
            assert!(
                matches!(crawler.evaluate(expression), Err(Error::XPathSyntax(_))),
                "{expression:?} is accepted"
            );
        }
        // The form feed is no blank in XML, and DEL is a character like any other.
        assert_eq!(
            scalars(&crawler, "'a\u{7f}b'"),
            [ScalarValue::String("a\u{7f}b".to_owned())]
        );
        assert_eq!(
            scalars(&crawler, "'\u{85}'"),
            [ScalarValue::String("\u{85}".to_owned())]
        );
        assert_eq!(
            scalars(&crawler, "'a\tb\nc\rd'"),
            [ScalarValue::String("a\tb\nc\rd".to_owned())]
        );
        assert_eq!(number(&crawler, "count(//p)\t"), 1.0);
    }
}
