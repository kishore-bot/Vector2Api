//! The document from its tokens. Nesting has a hard limit, so no document can
//! fill the stack.

use super::lexer::{Token, invalid, tokens};
use super::{
    Directive, Document, FieldSelection, Fragment, NameType, Operation, OperationKind, Refusal, Selection, Value,
    VariableDefinition,
};

/// The deepest nesting of selections, values and types.
const DEEPEST: usize = 64;

struct Parser {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
}

fn deeper(depth: usize) -> Result<usize, Refusal> {
    match depth < DEEPEST {
        true => Ok(depth + 1),
        false => Err(Refusal::TooLarge(format!("the document nests deeper than {DEEPEST}"))),
    }
}

impl Parser {
    fn next(&mut self) -> Result<Token, Refusal> {
        self.tokens.next().ok_or_else(|| invalid("the document ends too early"))
    }

    fn at(&mut self, mark: u8) -> bool {
        self.tokens.peek() == Some(&Token::Mark(mark))
    }

    fn eat(&mut self, mark: u8) -> bool {
        self.tokens.next_if_eq(&Token::Mark(mark)).is_some()
    }

    fn mark(&mut self, mark: u8) -> Result<(), Refusal> {
        match self.eat(mark) {
            true => Ok(()),
            false => Err(invalid(format!("{} is missing", char::from(mark)))),
        }
    }

    fn name(&mut self) -> Result<String, Refusal> {
        match self.next()? {
            Token::Name(name) => Ok(name),
            _ => Err(invalid("a name is missing")),
        }
    }

    /// A description before a definition says nothing to the server.
    fn description(&mut self) -> bool {
        self.tokens.next_if(|token| matches!(token, Token::Text(_))).is_some()
    }

    fn value(&mut self, constant: bool, depth: usize) -> Result<Value, Refusal> {
        let depth = deeper(depth)?;
        Ok(match self.next()? {
            Token::Mark(b'$') if !constant => Value::Variable(self.name()?),
            Token::Int(digits) => Value::Int(digits),
            Token::Float(digits) => Value::Float(digits),
            Token::Text(text) => Value::Text(text),
            Token::Name(name) => match name.as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                "null" => Value::Null,
                _ => Value::Enum(name),
            },
            Token::Mark(b'[') => {
                let mut items = Vec::new();
                while !self.eat(b']') {
                    items.push(self.value(constant, depth)?);
                }
                Value::List(items)
            }
            Token::Mark(b'{') => {
                let mut members: Vec<(String, Value)> = Vec::new();
                while !self.eat(b'}') {
                    let name = self.name()?;
                    self.mark(b':')?;
                    if members.iter().any(|(other, _)| *other == name) {
                        return Err(invalid(format!("the field {name} is given twice in an object")));
                    }
                    members.push((name, self.value(constant, depth)?));
                }
                Value::Object(members)
            }
            _ => return Err(invalid("a value is missing")),
        })
    }

    fn arguments(&mut self) -> Result<Vec<(String, Value)>, Refusal> {
        let mut args: Vec<(String, Value)> = Vec::new();
        if !self.eat(b'(') {
            return Ok(args);
        }
        loop {
            let name = self.name()?;
            self.mark(b':')?;
            if args.iter().any(|(other, _)| *other == name) {
                return Err(invalid(format!("the argument {name} is given twice")));
            }
            args.push((name, self.value(false, 0)?));
            if self.eat(b')') {
                return Ok(args);
            }
        }
    }

    fn directives(&mut self) -> Result<Vec<Directive>, Refusal> {
        let mut directives = Vec::new();
        while self.eat(b'@') {
            directives.push(Directive { name: self.name()?, args: self.arguments()? });
        }
        Ok(directives)
    }

    fn selections(&mut self, depth: usize) -> Result<Vec<Selection>, Refusal> {
        let depth = deeper(depth)?;
        self.mark(b'{')?;
        let mut selections = vec![self.selection(depth)?];
        while !self.eat(b'}') {
            selections.push(self.selection(depth)?);
        }
        Ok(selections)
    }

    fn selection(&mut self, depth: usize) -> Result<Selection, Refusal> {
        if self.tokens.next_if_eq(&Token::Spread).is_some() {
            if let Some(Token::Name(name)) = self.tokens.next_if(|one| matches!(one, Token::Name(n) if n != "on")) {
                return Ok(Selection::Spread { name, directives: self.directives()? });
            }
            let on = match self.tokens.next_if(|one| matches!(one, Token::Name(_))) {
                Some(_) => Some(self.name()?),
                None => None,
            };
            let directives = self.directives()?;
            return Ok(Selection::Inline { on, directives, selections: self.selections(depth)? });
        }
        let first = self.name()?;
        let (alias, name) = match self.eat(b':') {
            true => (Some(first), self.name()?),
            false => (None, first),
        };
        let args = self.arguments()?;
        let directives = self.directives()?;
        let selections = if self.at(b'{') { self.selections(depth)? } else { Vec::new() };
        Ok(Selection::Field(FieldSelection { alias, name, args, directives, selections }))
    }

    fn name_type(&mut self, depth: usize) -> Result<NameType, Refusal> {
        let depth = deeper(depth)?;
        let ty = match self.eat(b'[') {
            true => {
                let inner = self.name_type(depth)?;
                self.mark(b']')?;
                NameType::List(Box::new(inner))
            }
            false => NameType::Named(self.name()?),
        };
        Ok(match self.eat(b'!') {
            true => NameType::NonNull(Box::new(ty)),
            false => ty,
        })
    }

    fn variables(&mut self) -> Result<Vec<VariableDefinition>, Refusal> {
        let mut variables: Vec<VariableDefinition> = Vec::new();
        if !self.eat(b'(') {
            return Ok(variables);
        }
        loop {
            self.description();
            self.mark(b'$')?;
            let name = self.name()?;
            self.mark(b':')?;
            let ty = self.name_type(0)?;
            let default = if self.eat(b'=') { Some(self.value(true, 0)?) } else { None };
            if variables.iter().any(|one| one.name == name) {
                return Err(invalid(format!("the variable ${name} is declared twice")));
            }
            variables.push(VariableDefinition { name, ty, default });
            if self.eat(b')') {
                return Ok(variables);
            }
        }
    }

    fn operation(&mut self, kind: OperationKind) -> Result<Operation, Refusal> {
        let name = match self.tokens.next_if(|one| matches!(one, Token::Name(_))) {
            Some(Token::Name(name)) => Some(name),
            _ => None,
        };
        let variables = self.variables()?;
        if self.at(b'@') {
            return Err(invalid("an operation takes no directive here"));
        }
        Ok(Operation { kind, name, variables, selections: self.selections(0)? })
    }

    fn definition(&mut self, document: &mut Document) -> Result<(), Refusal> {
        let described = self.description();
        if self.at(b'{') {
            if described {
                return Err(invalid("a short query takes no description"));
            }
            let selections = self.selections(0)?;
            let kind = OperationKind::Query;
            document.operations.push(Operation { kind, name: None, variables: Vec::new(), selections });
            return Ok(());
        }
        let kind = match self.name()?.as_str() {
            "query" => OperationKind::Query,
            "mutation" => OperationKind::Mutation,
            "subscription" => OperationKind::Subscription,
            "fragment" => {
                let name = self.name()?;
                if name == "on" || document.fragment(&name).is_some() || self.name()? != "on" {
                    return Err(invalid("a fragment is written fragment NAME on TYPE, with one NAME each"));
                }
                let on = self.name()?;
                if self.at(b'@') {
                    return Err(invalid("a fragment takes no directive here"));
                }
                document.fragments.push(Fragment { name, on, selections: self.selections(0)? });
                return Ok(());
            }
            _ => return Err(invalid("a document holds only operations and fragments")),
        };
        document.operations.push(self.operation(kind)?);
        Ok(())
    }
}

/// The document of `text`, with `limit` tokens at most.
pub(crate) fn parse(text: &str, limit: usize) -> Result<Document, Refusal> {
    let mut parser = Parser { tokens: tokens(text, limit)?.into_iter().peekable() };
    let mut document = Document::default();
    while parser.tokens.peek().is_some() {
        parser.definition(&mut document)?;
    }
    let operations = &document.operations;
    if operations.is_empty() {
        return Err(invalid("the document has no operation"));
    }
    for (at, one) in operations.iter().enumerate() {
        if one.name.is_none() && operations.len() > 1 {
            return Err(invalid("an operation without a name must be the only one"));
        }
        if one.name.is_some() && operations[..at].iter().any(|other| other.name == one.name) {
            return Err(invalid("two operations have one name"));
        }
    }
    Ok(document)
}
