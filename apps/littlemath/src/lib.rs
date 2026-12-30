//! LittleMath: a bounded, allocation-free expression engine.
//!
//! * [`lexer`] reads UTF-8 text without storing tokens.
//! * [`compile`] is a Pratt parser that emits a fixed-capacity [`Program`]
//!   (bytecode plus constant pool). Recursion depth, code length, constant
//!   count and evaluation stack depth are all checked at compile time.
//! * [`vm`] evaluates a program for any [`Real`] (`f32` or `f64`).
//! * [`analysis`] holds the numerical methods used by Graphing.
//! * [`integer`] is the separate integer evaluator for Programmer mode.
//!
//! Every limit is a `const` so callers can budget RAM and time from them.
#![no_std]
#![forbid(unsafe_code)]

pub mod analysis;
pub mod compile;
pub mod format;
pub mod integer;
pub mod lexer;
pub mod real;
pub mod vm;

pub use compile::{Program, compile};
pub use real::Real;
pub use vm::{Angle, Vars, eval};

/// Longest accepted source text in bytes.
pub const MAX_SOURCE: usize = 256;
/// Bytecode capacity of one [`Program`].
pub const MAX_CODE: usize = 128;
/// Constant pool capacity of one [`Program`].
pub const MAX_CONSTS: usize = 32;
/// Deepest evaluation stack a program may need.
pub const MAX_STACK: usize = 32;
/// Deepest parser recursion (nested parentheses, prefixes, arguments).
pub const MAX_DEPTH: usize = 32;

/// Every way an expression can fail. Positions are byte offsets into the
/// source text so the UI can place a caret on the problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathError {
    /// Unexpected token at the byte offset.
    Syntax(u16),
    /// Name is neither a variable, a constant nor a function.
    UnknownName(u16),
    /// Wrong number of function arguments at the byte offset.
    Arity(u16),
    /// Source is longer than [`MAX_SOURCE`].
    TooLong,
    /// Nesting is deeper than [`MAX_DEPTH`].
    TooDeep,
    /// Program needs more than [`MAX_CODE`], [`MAX_CONSTS`] or [`MAX_STACK`].
    TooComplex,
    /// Argument outside a function's domain (sqrt(-1), ln(0), asin(2) ...).
    Domain,
    /// Division or modulo by exactly zero.
    DivZero,
    /// A finite computation produced an infinite result.
    Overflow,
    /// Result is not a number for another reason.
    Undefined,
    /// Iteration or evaluation budget exhausted.
    Budget,
}

impl MathError {
    /// A short, language-neutral identifier for message tables.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Syntax(_) => "syntax",
            Self::UnknownName(_) => "name",
            Self::Arity(_) => "arity",
            Self::TooLong => "long",
            Self::TooDeep => "deep",
            Self::TooComplex => "complex",
            Self::Domain => "domain",
            Self::DivZero => "div0",
            Self::Overflow => "overflow",
            Self::Undefined => "undefined",
            Self::Budget => "budget",
        }
    }

    pub const fn position(self) -> Option<u16> {
        match self {
            Self::Syntax(p) | Self::UnknownName(p) | Self::Arity(p) => Some(p),
            _ => None,
        }
    }
}
