//! XPath 1.0 abstract syntax tree.

/// Binary operator in XPath 1.0 expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

/// XPath 1.0 axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    Child,
    Descendant,
    DescendantOrSelf,
    Parent,
    Ancestor,
    AncestorOrSelf,
    FollowingSibling,
    PrecedingSibling,
    Following,
    Preceding,
    Attribute,
    Current,
    Namespace,
}

impl Axis {
    /// Returns true if predicates on this axis number nodes in reverse document order.
    pub const fn is_reverse(self) -> bool {
        matches!(
            self,
            Self::Ancestor | Self::AncestorOrSelf | Self::PrecedingSibling | Self::Preceding
        )
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "child" => Some(Self::Child),
            "descendant" => Some(Self::Descendant),
            "descendant-or-self" => Some(Self::DescendantOrSelf),
            "parent" => Some(Self::Parent),
            "ancestor" => Some(Self::Ancestor),
            "ancestor-or-self" => Some(Self::AncestorOrSelf),
            "following-sibling" => Some(Self::FollowingSibling),
            "preceding-sibling" => Some(Self::PrecedingSibling),
            "following" => Some(Self::Following),
            "preceding" => Some(Self::Preceding),
            "attribute" => Some(Self::Attribute),
            "self" => Some(Self::Current),
            "namespace" => Some(Self::Namespace),
            _ => None,
        }
    }
}

/// XPath 1.0 node test in a location step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeTest {
    /// `*` (matches elements on element axes, attributes on attribute axis).
    Any,
    /// `prefix:*` (matches any element/attribute in the prefix's namespace).
    PrefixWildcard(String),
    /// `local` or `prefix:local`.
    Name { prefix: Option<String>, local: String },
    /// `node()`
    Node,
    /// `text()`
    Text,
    /// `comment()`
    Comment,
    /// `processing-instruction(target?)`
    ProcessingInstruction(Option<String>),
}

/// A single location step (`axis::node_test[pred1][pred2]...`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Step {
    pub axis: Axis,
    pub node_test: NodeTest,
    pub predicates: Vec<Expr>,
}

/// XPath 1.0 expression AST node.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Neg(Box<Expr>),
    Union(Vec<Expr>),
    Path {
        absolute: bool,
        steps: Vec<Step>,
    },
    Filter {
        primary: Box<Expr>,
        predicates: Vec<Expr>,
        tail_steps: Vec<Step>,
    },
    Literal(String),
    Number(f64),
    FunctionCall {
        name: String,
        args: Vec<Expr>,
    },
}

impl Expr {
    /// Whether the expression reads nothing of the context it is evaluated in: neither the
    /// context node, nor its position or size, nor what a function takes from it when it is
    /// called without an argument. Such an expression answers the same everywhere in a document,
    /// so it is evaluated once, however many context nodes it is evaluated for.
    pub(crate) fn is_context_free(&self) -> bool {
        match self {
            Self::Literal(_) | Self::Number(_) => true,
            // An absolute path and a filter expression give a context of their own to all they hold.
            Self::Path { absolute: true, .. } => true,
            Self::Filter { primary, .. } => primary.is_context_free(),
            Self::Path { absolute: false, .. } => false,
            Self::Neg(inner) => inner.is_context_free(),
            Self::Union(branches) => branches.iter().all(Self::is_context_free),
            Self::Binary { left, right, .. } => left.is_context_free() && right.is_context_free(),
            // `lang()` reads the `xml:lang` of the context node, with or without an argument.
            Self::FunctionCall { name, args } => {
                name != "lang"
                    && (!args.is_empty() || !reads_its_context(name))
                    && args.iter().all(Self::is_context_free)
            }
        }
    }
}

/// Whether the function `name`, called without an argument, reads its argument from the context
/// node or its position.
fn reads_its_context(name: &str) -> bool {
    matches!(
        name,
        "id" | "local-name"
            | "name"
            | "namespace-uri"
            | "normalize-space"
            | "number"
            | "string"
            | "string-length"
            | "position"
            | "last"
    )
}
