//! A random JUEL tree keeps its structure on the way to FEEL.

use proptest::prelude::*;

use super::translate;
use crate::ast::{ArithmeticOp, Node, NodeKind, Selector, Test};
use crate::limits::Limits;
use crate::names::Names;
use crate::parser::compile;

#[derive(Debug, Clone)]
enum Tree {
    /// JUEL, and the same value as [`show`] writes it.
    Leaf(&'static str, &'static str),
    /// `not`, `-` or `empty`
    Unary(&'static str, Box<Tree>),
    Binary(&'static str, Box<Tree>, Box<Tree>),
    Choice(Box<[Tree; 3]>),
    Key(Box<Tree>, &'static str),
    Text(Box<Tree>, &'static str),
    Index(Box<Tree>, u8),
}

/// The operator in FEEL, all spellings in JUEL, and how tight JUEL binds it.
const OPERATORS: &[(&str, &[&str], u8)] = &[
    ("or", &["||", " or "], 1),
    ("and", &["&&", " and "], 2),
    ("=", &["==", " eq "], 3),
    ("!=", &["!=", " ne "], 3),
    ("<", &["<", " lt "], 4),
    ("<=", &["<=", " le "], 4),
    (">", &[">", " gt "], 4),
    (">=", &[">=", " ge "], 4),
    ("+", &["+"], 5),
    ("-", &["-"], 5),
    ("*", &["*"], 6),
    ("/", &["/", " div "], 6),
];

impl Tree {
    fn binding(&self) -> u8 {
        match self {
            Self::Choice(_) => 0,
            Self::Binary(op, ..) => OPERATORS.iter().find(|o| o.0 == *op).unwrap().2,
            Self::Unary(..) => 7,
            _ => 8,
        }
    }

    /// JUEL with only the parentheses it needs. `spelling` chooses between the
    /// spellings of an operator.
    fn juel(&self, place: u8, spelling: usize) -> String {
        let of = |tree: &Self, place| tree.juel(place, spelling / 2);
        let text = match self {
            Self::Leaf(juel, _) => (*juel).to_owned(),
            Self::Unary(op, a) => {
                let op = match *op {
                    "not" => ["!", "not "][spelling % 2],
                    "empty" => "empty ",
                    _ => "-",
                };
                format!("{op}{}", of(a, 7))
            }
            Self::Binary(op, a, b) => {
                let (_, spellings, own) = OPERATORS.iter().find(|o| o.0 == *op).unwrap();
                let op = spellings[spelling % spellings.len()];
                format!("{}{op}{}", of(a, *own), of(b, own + 1))
            }
            Self::Choice(parts) => {
                let [a, b, c] = &**parts;
                format!("{} ? {} : {}", of(a, 1), of(b, 0), of(c, 0))
            }
            // JUEL reads `5.b` as the number `5.` and a name.
            Self::Key(a, key) if matches!(**a, Self::Leaf(..)) => {
                format!("({}).{key}", of(a, 8))
            }
            Self::Key(a, key) => format!("{}.{key}", of(a, 8)),
            Self::Text(a, key) => format!("{}['{key}']", of(a, 8)),
            Self::Index(a, index) => format!("{}[{index}]", of(a, 8)),
        };
        if self.binding() < place {
            format!("({text})")
        } else {
            text
        }
    }

    /// The structure that the FEEL tree must have, in the form of [`show`].
    fn expected(&self) -> String {
        match self {
            Self::Leaf(_, feel) => (*feel).to_owned(),
            Self::Unary(op, a) => format!("({op} {})", a.expected()),
            Self::Binary(op, a, b) => format!("({op} {} {})", a.expected(), b.expected()),
            Self::Choice(parts) => {
                let [a, b, c] = &**parts;
                format!("(if {} {} {})", a.expected(), b.expected(), c.expected())
            }
            Self::Key(a, key) | Self::Text(a, key) => format!("(key {} {key})", a.expected()),
            Self::Index(a, index) => format!("(at {} {})", a.expected(), index + 1),
        }
    }

    /// Whether ADR-0039 lets `+` add this.
    fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Leaf("5" | "1.5" | ".5", _)
                | Self::Unary("-", _)
                | Self::Binary("+" | "-" | "*" | "/", ..)
        )
    }

    fn is_translated(&self) -> bool {
        match self {
            Self::Leaf(..) => true,
            Self::Unary(_, a) | Self::Key(a, _) | Self::Text(a, _) | Self::Index(a, _) => {
                a.is_translated()
            }
            Self::Binary(op, a, b) => {
                (*op != "+" || a.is_numeric() || b.is_numeric())
                    && a.is_translated()
                    && b.is_translated()
            }
            Self::Choice(parts) => parts.iter().all(Self::is_translated),
        }
    }
}

/// The structure of a FEEL tree. Chains are shown from left to right, as they
/// are evaluated.
fn show(node: &Node) -> String {
    let chain = |op: &str, nodes: &[Node]| {
        let mut nodes = nodes.iter().map(show);
        let first = nodes.next().unwrap();
        nodes.fold(first, |left, right| format!("({op} {left} {right})"))
    };
    match &node.kind {
        NodeKind::Literal(value) => value.to_string(),
        NodeKind::Variable(name) => name.to_string(),
        NodeKind::Call(function, arguments) => match (function.name, &arguments[..]) {
            ("get value", [a, key]) => {
                format!("(key {} {})", show(a), show(key).trim_matches('"'))
            }
            (name, []) => name.to_owned(),
            (name, _) => panic!("unexpected {name}"),
        },
        NodeKind::Path(base, selectors) => {
            selectors
                .iter()
                .fold(show(base), |base, selector| match selector {
                    Selector::Key(key) => format!("(key {base} {key})"),
                    Selector::Filter(position) => format!("(at {base} {})", show(position)),
                })
        }
        NodeKind::Negate(a) => format!("(- {})", show(a)),
        NodeKind::Not(a) => format!("(not {})", show(a)),
        NodeKind::Arithmetic(first, rest) => rest.iter().fold(show(first), |left, (op, right)| {
            let op = match op {
                ArithmeticOp::Add => "+",
                ArithmeticOp::Sub => "-",
                ArithmeticOp::Mul => "*",
                ArithmeticOp::Div => "/",
                ArithmeticOp::Pow => "**",
            };
            format!("({op} {left} {})", show(right))
        }),
        NodeKind::Compare(op, sides) => {
            format!("({} {} {})", op.symbol(), show(&sides.0), show(&sides.1))
        }
        NodeKind::In(a, tests) => {
            assert!(matches!(&tests[..], [Test::Matches(list)]
                if matches!(&list.kind, NodeKind::List(items) if items.len() == 4)));
            format!("(empty {})", show(a))
        }
        NodeKind::And(nodes) => chain("and", nodes),
        NodeKind::Or(nodes) => chain("or", nodes),
        NodeKind::If(parts) => format!(
            "(if {} {} {})",
            show(&parts.0),
            show(&parts.1),
            show(&parts.2)
        ),
        other => panic!("unexpected {other:?}"),
    }
}

fn trees() -> impl Strategy<Value = Tree> {
    let leaf = prop::sample::select(vec![
        ("a", "a"),
        // Parts of FEEL names with spaces, words of FEEL and other letters.
        ("date", "date"),
        ("time", "time"),
        ("years", "years"),
        ("months", "months"),
        ("instance", "instance"),
        ("of", "of"),
        ("item", "item"),
        ("partial", "partial"),
        ("now", "now"),
        ("µ", "µ"),
        ("5", "5"),
        ("1.5", "1.5"),
        (".5", "0.5"),
        ("null", "null"),
        ("true", "true"),
        ("'s'", "\"s\""),
        // JUEL reads `a ? b : now()` as a call of the function `b:now`.
        ("(now())", "now"),
    ])
    .prop_map(|(juel, feel)| Tree::Leaf(juel, feel));
    leaf.prop_recursive(5, 40, 3, |inner| {
        let operator = prop::sample::select(OPERATORS).prop_map(|o| o.0);
        let unary = prop::sample::select(vec!["not", "-", "empty"]);
        let key = prop::sample::select(vec!["b", "time", "offset", "duration", "ª"]);
        let boxed = inner.clone().prop_map(Box::new);
        prop_oneof![
            4 => (operator, boxed.clone(), boxed.clone())
                .prop_map(|(op, a, b)| Tree::Binary(op, a, b)),
            2 => (unary, boxed.clone()).prop_map(|(op, a)| Tree::Unary(op, a)),
            1 => prop::array::uniform3(inner).prop_map(|parts| Tree::Choice(Box::new(parts))),
            1 => (boxed.clone(), key.clone()).prop_map(|(a, key)| Tree::Key(a, key)),
            1 => (boxed.clone(), key).prop_map(|(a, key)| Tree::Text(a, key)),
            1 => (boxed, 0..3_u8).prop_map(|(a, index)| Tree::Index(a, index)),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4_000))]

    #[test]
    fn the_structure_survives(tree in trees(), spelling in any::<usize>()) {
        let limits = Limits::default();
        let source = format!("${{{}}}", tree.juel(0, spelling));
        let translation = translate(&source, &limits);
        prop_assert_eq!(translation.is_ok(), tree.is_translated(), "{}", source);
        if let Ok(translation) = translation {
            let expr = compile(&translation.feel, &Names::default(), &limits).unwrap();
            prop_assert_eq!(show(expr.root()), tree.expected(), "{} -> {}", source, translation.feel);
        }
    }
}
