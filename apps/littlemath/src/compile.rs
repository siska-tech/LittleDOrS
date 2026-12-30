//! Pratt parser that emits bounded bytecode.
//!
//! Binding powers (left / right):
//!
//! | operators | left | right | note |
//! |---|---:|---:|---|
//! | `< <= > >= = <>` | 2 | 3 | 1 or 0 |
//! | `+ -` | 4 | 5 | `a ± b%` means `a·(1 ± b/100)` |
//! | `* /`, implicit | 6 | 7 | `2x`, `2(x+1)`, `(a)(b)`, `2sin(x)` |
//! | prefix `- +` | – | 8 | `-x^2` is `-(x^2)` |
//! | `^` | 11 | 10 | right associative |
//! | postfix `! % ²` | 12 | – | |
//! | prefix `√` | – | 12 | `√2x` is `(√2)·x` |
use crate::lexer::{Lexer, Tok};
use crate::{MAX_CODE, MAX_CONSTS, MAX_DEPTH, MAX_SOURCE, MAX_STACK, MathError};

/// Variable slots. `ans` and `m` (memory) are set by the calculator.
pub const VARIABLES: [&str; 10] = ["x", "y", "t", "theta", "ans", "m", "a", "b", "c", "d"];
pub const X: u8 = 0;
pub const Y: u8 = 1;
pub const T: u8 = 2;
pub const THETA: u8 = 3;
pub const ANS: u8 = 4;
pub const MEM: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F1 {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Exp,
    Ln,
    Log10,
    Log2,
    Sqrt,
    Cbrt,
    Abs,
    Floor,
    Ceil,
    Round,
    Trunc,
    Sign,
    Gamma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F2 {
    Atan2,
    Min,
    Max,
    Mod,
    Root,
    LogBase,
    Ncr,
    Npr,
    Pow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Const(u8),
    Var(u8),
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Neg,
    Fact,
    Pct,
    AddPct,
    SubPct,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    F1(F1),
    F2(F2),
    /// Pop the condition; jump to the target when it is zero.
    Jz(u8),
    Jmp(u8),
}

impl Op {
    const fn effect(self) -> i8 {
        match self {
            Self::Const(_) | Self::Var(_) => 1,
            Self::Neg | Self::Fact | Self::Pct | Self::F1(_) | Self::Jmp(_) => 0,
            Self::Jz(_) => -1,
            _ => -1,
        }
    }
}

enum Name {
    Var(u8),
    Const(f64),
    F1(F1),
    F2(F2, u8, u8),
    Fold(F2),
    Sum,
    Avg,
    If,
    Log,
}

fn lookup(name: &str) -> Option<Name> {
    let mut lower = [0u8; 12];
    let bytes = name.as_bytes();
    for (out, byte) in lower.iter_mut().zip(bytes) {
        *out = byte.to_ascii_lowercase();
    }
    let lower = core::str::from_utf8(&lower[..bytes.len()]).ok()?;
    if let Some(slot) = VARIABLES.iter().position(|&v| v == lower) {
        return Some(Name::Var(slot as u8));
    }
    use F1::*;
    Some(match lower {
        "pi" => Name::Const(core::f64::consts::PI),
        "e" => Name::Const(core::f64::consts::E),
        "tau" => Name::Const(core::f64::consts::TAU),
        "sin" => Name::F1(Sin),
        "cos" => Name::F1(Cos),
        "tan" => Name::F1(Tan),
        "asin" | "arcsin" => Name::F1(Asin),
        "acos" | "arccos" => Name::F1(Acos),
        "atan" | "arctan" => Name::F1(Atan),
        "sinh" => Name::F1(Sinh),
        "cosh" => Name::F1(Cosh),
        "tanh" => Name::F1(Tanh),
        "asinh" => Name::F1(Asinh),
        "acosh" => Name::F1(Acosh),
        "atanh" => Name::F1(Atanh),
        "exp" => Name::F1(Exp),
        "ln" => Name::F1(Ln),
        "log" => Name::Log,
        "log10" => Name::F1(Log10),
        "log2" => Name::F1(Log2),
        "sqrt" => Name::F1(Sqrt),
        "cbrt" => Name::F1(Cbrt),
        "abs" => Name::F1(Abs),
        "floor" | "int" => Name::F1(Floor),
        "ceil" => Name::F1(Ceil),
        "round" => Name::F1(Round),
        "trunc" => Name::F1(Trunc),
        "sign" | "sgn" => Name::F1(Sign),
        "gamma" => Name::F1(Gamma),
        "atan2" => Name::F2(F2::Atan2, 2, 2),
        "mod" => Name::F2(F2::Mod, 2, 2),
        "root" => Name::F2(F2::Root, 2, 2),
        "ncr" => Name::F2(F2::Ncr, 2, 2),
        "npr" => Name::F2(F2::Npr, 2, 2),
        "pow" => Name::F2(F2::Pow, 2, 2),
        "min" => Name::Fold(F2::Min),
        "max" => Name::Fold(F2::Max),
        "sum" => Name::Sum,
        "avg" | "average" | "mean" => Name::Avg,
        "if" => Name::If,
        _ => return None,
    })
}

/// A compiled expression. Clone is a plain copy (no heap).
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    code: [Op; MAX_CODE],
    len: u8,
    consts: [f64; MAX_CONSTS],
    nconst: u8,
    max_stack: u8,
    uses: u16,
}

impl Program {
    pub const EMPTY: Self = Self {
        code: [Op::Add; MAX_CODE],
        len: 0,
        consts: [0.0; MAX_CONSTS],
        nconst: 0,
        max_stack: 0,
        uses: 0,
    };

    pub fn ops(&self) -> &[Op] {
        &self.code[..usize::from(self.len)]
    }

    pub fn constant(&self, index: u8) -> f64 {
        self.consts[usize::from(index)]
    }

    pub const fn max_stack(&self) -> usize {
        self.max_stack as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// True when the expression reads the variable slot (for example
    /// [`X`] in a graph function).
    pub const fn uses(&self, slot: u8) -> bool {
        self.uses & (1 << slot) != 0
    }
}

struct Parser<'a> {
    lex: Lexer<'a>,
    tok: Tok<'a>,
    pos: u16,
    prog: Program,
    depth: usize,
    stack: usize,
}

/// Parse and compile `src`. Empty input is a syntax error at offset 0.
pub fn compile(src: &str) -> Result<Program, MathError> {
    if src.len() > MAX_SOURCE {
        return Err(MathError::TooLong);
    }
    let mut parser = Parser {
        lex: Lexer::new(src),
        tok: Tok::End,
        pos: 0,
        prog: Program::EMPTY,
        depth: 0,
        stack: 0,
    };
    parser.advance()?;
    parser.expr(0)?;
    if parser.tok != Tok::End {
        return Err(MathError::Syntax(parser.pos));
    }
    debug_assert_eq!(parser.stack, 1);
    Ok(parser.prog)
}

impl<'a> Parser<'a> {
    fn advance(&mut self) -> Result<(), MathError> {
        (self.tok, self.pos) = self.lex.next()?;
        Ok(())
    }

    fn emit(&mut self, op: Op) -> Result<(), MathError> {
        let at = usize::from(self.prog.len);
        if at >= MAX_CODE {
            return Err(MathError::TooComplex);
        }
        self.prog.code[at] = op;
        self.prog.len += 1;
        self.stack = (self.stack as isize + isize::from(op.effect())) as usize;
        if self.stack > MAX_STACK {
            return Err(MathError::TooComplex);
        }
        self.prog.max_stack = self.prog.max_stack.max(self.stack as u8);
        if let Op::Var(slot) = op {
            self.prog.uses |= 1 << slot;
        }
        Ok(())
    }

    fn constant(&mut self, value: f64) -> Result<(), MathError> {
        let pool = &self.prog.consts[..usize::from(self.prog.nconst)];
        let index = match pool.iter().position(|c| c.to_bits() == value.to_bits()) {
            Some(index) => index,
            None => {
                let index = usize::from(self.prog.nconst);
                if index >= MAX_CONSTS {
                    return Err(MathError::TooComplex);
                }
                self.prog.consts[index] = value;
                self.prog.nconst += 1;
                index
            }
        };
        self.emit(Op::Const(index as u8))
    }

    fn expect(&mut self, tok: Tok<'_>) -> Result<(), MathError> {
        if self.tok != tok {
            return Err(MathError::Syntax(self.pos));
        }
        self.advance()
    }

    /// Returns true when the subexpression's last operation was postfix `%`.
    fn expr(&mut self, min_bp: u8) -> Result<bool, MathError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(MathError::TooDeep);
        }
        let mut pct = self.prefix()?;
        loop {
            let (op, l, r) = match self.tok {
                Tok::Lt => (Op::Lt, 2, 3),
                Tok::Le => (Op::Le, 2, 3),
                Tok::Gt => (Op::Gt, 2, 3),
                Tok::Ge => (Op::Ge, 2, 3),
                Tok::Eq => (Op::Eq, 2, 3),
                Tok::Ne => (Op::Ne, 2, 3),
                Tok::Plus => (Op::Add, 4, 5),
                Tok::Minus => (Op::Sub, 4, 5),
                Tok::Star => (Op::Mul, 6, 7),
                Tok::Slash => (Op::Div, 6, 7),
                Tok::Caret => (Op::Pow, 11, 10),
                Tok::Bang => (Op::Fact, 12, 0),
                Tok::Percent => (Op::Pct, 12, 0),
                Tok::Square => (Op::Pow, 12, 0),
                // Implicit multiplication before a name, parenthesis or root.
                Tok::Ident(_) | Tok::LParen | Tok::Root => (Op::Mul, 6, 0xff),
                _ => break,
            };
            if l < min_bp {
                break;
            }
            match self.tok {
                Tok::Bang | Tok::Percent => {
                    self.advance()?;
                    self.emit(op)?;
                    pct = op == Op::Pct;
                    continue;
                }
                Tok::Square => {
                    self.advance()?;
                    self.constant(2.0)?;
                    self.emit(Op::Pow)?;
                    pct = false;
                    continue;
                }
                _ => {}
            }
            let r = if r == 0xff { 7 } else {
                self.advance()?;
                r
            };
            let rhs_pct = self.expr(r)?;
            let op = match (op, rhs_pct) {
                (Op::Add, true) => Op::AddPct,
                (Op::Sub, true) => Op::SubPct,
                (op, _) => op,
            };
            self.emit(op)?;
            pct = false;
        }
        self.depth -= 1;
        Ok(pct)
    }

    fn prefix(&mut self) -> Result<bool, MathError> {
        let pos = self.pos;
        match self.tok {
            Tok::Num(value) => {
                self.advance()?;
                self.constant(value)?;
                // `2 3` is rejected rather than read as 23 or 6.
                if matches!(self.tok, Tok::Num(_)) {
                    return Err(MathError::Syntax(self.pos));
                }
            }
            Tok::Minus => {
                self.advance()?;
                self.expr(8)?;
                self.emit(Op::Neg)?;
            }
            Tok::Plus => {
                self.advance()?;
                self.expr(8)?;
            }
            Tok::Root => {
                self.advance()?;
                self.expr(12)?;
                self.emit(Op::F1(F1::Sqrt))?;
            }
            Tok::LParen => {
                self.advance()?;
                self.expr(0)?;
                self.expect(Tok::RParen)?;
            }
            Tok::Ident(name) => {
                self.advance()?;
                match lookup(name).ok_or(MathError::UnknownName(pos))? {
                    Name::Var(slot) => self.emit(Op::Var(slot))?,
                    Name::Const(value) => self.constant(value)?,
                    name => self.call(name, pos)?,
                }
            }
            _ => return Err(MathError::Syntax(pos)),
        }
        Ok(false)
    }

    fn call(&mut self, name: Name, pos: u16) -> Result<(), MathError> {
        self.expect(Tok::LParen)?;
        if let Name::If = name {
            return self.conditional(pos);
        }
        let mut count = 0u8;
        if self.tok != Tok::RParen {
            loop {
                self.expr(0)?;
                count += 1;
                match name {
                    Name::Fold(f) if count > 1 => self.emit(Op::F2(f))?,
                    Name::Sum | Name::Avg if count > 1 => self.emit(Op::Add)?,
                    _ => {}
                }
                if self.tok != Tok::Comma {
                    break;
                }
                self.advance()?;
            }
        }
        self.expect(Tok::RParen)?;
        let arity = |ok: bool| if ok { Ok(()) } else { Err(MathError::Arity(pos)) };
        match name {
            Name::F1(f) => {
                arity(count == 1)?;
                self.emit(Op::F1(f))
            }
            Name::F2(f, low, high) => {
                arity((low..=high).contains(&count))?;
                self.emit(Op::F2(f))
            }
            Name::Log => {
                arity(count == 1 || count == 2)?;
                self.emit(if count == 1 { Op::F1(F1::Log10) } else { Op::F2(F2::LogBase) })
            }
            Name::Fold(_) | Name::Sum => arity(count >= 1),
            Name::Avg => {
                arity(count >= 1)?;
                if count > 1 {
                    self.constant(f64::from(count))?;
                    self.emit(Op::Div)?;
                }
                Ok(())
            }
            Name::Var(_) | Name::Const(_) | Name::If => unreachable!(),
        }
    }

    /// `if(c, a, b)` evaluates only the selected branch.
    fn conditional(&mut self, pos: u16) -> Result<(), MathError> {
        self.expr(0)?;
        self.expect(Tok::Comma).map_err(|_| MathError::Arity(pos))?;
        let jz = usize::from(self.prog.len);
        self.emit(Op::Jz(0))?;
        let base = self.stack;
        self.expr(0)?;
        self.expect(Tok::Comma).map_err(|_| MathError::Arity(pos))?;
        let jmp = usize::from(self.prog.len);
        self.emit(Op::Jmp(0))?;
        self.stack = base;
        self.prog.code[jz] = Op::Jz(self.prog.len);
        self.expr(0)?;
        self.expect(Tok::RParen).map_err(|_| MathError::Arity(pos))?;
        self.prog.code[jmp] = Op::Jmp(self.prog.len);
        Ok(())
    }
}
