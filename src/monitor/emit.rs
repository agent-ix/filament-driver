// SPDX-License-Identifier: AGPL-3.0-or-later
//! Emit the dependency-free runtime monitor for the checked FR-834 fragment.

use std::collections::{BTreeMap, BTreeSet};

use filament_checked::model::temporal::TemporalProfile;
use filament_contract_model::{
    BoundedDomainForm, CheckedApplicationOperation, CheckedLiteralValue, CheckedNodeId,
    CheckedNodeKind, CheckedPackageV2, CheckedSemanticNodeV2, CheckedTerm, CompositeTypeForm,
    ScalarTypeForm,
};
use filament_exact::{Bounds, LimitKind, Stop, StorageBudget};
use fsl_package_read::checked_views::{
    temporal_subject, ActivationArgument, FormulaOperation, OperatorDirection,
};
use ix_trace_rs::implements;
use proc_macro2::{Ident, Literal, TokenStream};
use quote::{format_ident, quote};
use sha2::{Digest, Sha256};

pub(crate) enum EmitError {
    Unsupported(&'static str),
    Stopped(Stop),
}

impl From<Stop> for EmitError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

use EmitError::Unsupported;

pub(crate) fn package_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[implements("FR-033-AC-2", "FR-033-AC-3", "FR-033-AC-4")]
pub(crate) fn emit(
    package: &CheckedPackageV2,
    node: &CheckedNodeId,
    clause: &str,
    digest: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Vec<u8>, EmitError> {
    let view = temporal_subject(package, node, bounds, storage)?
        .map_err(|_| Unsupported("a claim other than a checked temporal clause"))?;
    let profile = fsl_semantics_check::check::temporal_profile_from_identity(
        &view.profile().definition.identity,
    );
    match profile {
        Some(TemporalProfile::InfiniteTrace | TemporalProfile::EventPositionFalseExtension) => {}
        Some(TemporalProfile::Timed) => return Err(Unsupported("the timed profile")),
        _ => return Err(Unsupported("the selected temporal profile")),
    }
    if !view.captures().is_empty() {
        return Err(Unsupported("captures"));
    }
    if !matches!(view.activation(), ActivationArgument::Origin) {
        return Err(Unsupported("on each activation"));
    }
    if view
        .formula_graph()
        .iter()
        .any(|node| node.direction() == Some(OperatorDirection::Past))
    {
        return Err(Unsupported("a past operator"));
    }
    if view
        .formula_graph()
        .iter()
        .any(|node| node.interval.is_some())
    {
        return Err(Unsupported("a temporal window"));
    }
    let [always, holds] = view.formula_graph() else {
        return Err(Unsupported(
            "nested temporal operators outside always holds",
        ));
    };
    if always.kind() != Some(FormulaOperation::Always)
        || holds.kind() != Some(FormulaOperation::Holds)
    {
        return Err(Unsupported("a temporal formula other than always holds"));
    }
    let [predicate] = view.predicate_leaves() else {
        return Err(Unsupported("a formula without one checked state predicate"));
    };
    let record = &checked_node(package, view.over())
        .ok_or(Unsupported("an unresolved subject binder"))?
        .semantic_type;
    if package.node_kind(record) != Some(CheckedNodeKind::CompositeType(CompositeTypeForm::Record))
    {
        return Err(Unsupported("a model-object or other non-record subject"));
    }
    let Some(CheckedTerm::Aggregate { members, .. }) = package.term(record) else {
        return Err(Unsupported("a record without checked field declarations"));
    };

    let mut emitter = Emitter {
        package,
        subject: view.over(),
        record,
        bounds,
        storage,
        fields: Vec::with_capacity(members.len()),
        enums: Vec::new(),
        types: ["Reading", "Verdict", "Monitor"].map(str::to_owned).into(),
        statements: Vec::new(),
    };
    let mut field_names = BTreeSet::new();
    for member in members {
        bounds.poll()?;
        let CheckedTerm::Binding { name, value, .. } = member else {
            return Err(Unsupported("an unsupported record member"));
        };
        let CheckedTerm::Reference { target } = value.as_ref() else {
            return Err(Unsupported("an optional or compound record field"));
        };
        let kind = emitter.field_type(target)?;
        let rust = rust_name(
            name.as_ref(),
            "field",
            emitter.fields.len(),
            &mut field_names,
        );
        emitter.fields.push(Field {
            source: name.as_ref(),
            rust,
            kind,
        });
    }
    let expression = emitter.expression(predicate)?;
    if !matches!(expression.kind, Kind::Boolean) {
        return Err(Unsupported("a non-Boolean state predicate"));
    }
    let output = emitter.module(&expression.local, clause, digest);
    let file =
        syn::parse2(output).map_err(|_| Unsupported("an unrepresentable Rust identifier"))?;
    bounds.poll()?;
    Ok(prettyplease::unparse(&file).into_bytes())
}

#[derive(Clone, Copy)]
struct Interval {
    min: i128,
    max: i128,
}

#[derive(Clone, Copy)]
enum Kind {
    Boolean,
    Integer(Interval),
    Enum(usize),
}

struct Field<'a> {
    source: &'a str,
    rust: Ident,
    kind: Kind,
}

struct Enumeration<'a> {
    id: &'a CheckedNodeId,
    rust: Ident,
    cases: Vec<(&'a str, Ident)>,
}

#[derive(Clone)]
struct Expression {
    kind: Kind,
    local: Ident,
}

struct Emitter<'a> {
    package: &'a CheckedPackageV2,
    subject: &'a CheckedNodeId,
    record: &'a CheckedNodeId,
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
    fields: Vec<Field<'a>>,
    enums: Vec<Enumeration<'a>>,
    types: BTreeSet<String>,
    statements: Vec<TokenStream>,
}

impl<'a> Emitter<'a> {
    fn field_type(&mut self, id: &'a CheckedNodeId) -> Result<Kind, EmitError> {
        match self.package.node_kind(id) {
            Some(CheckedNodeKind::ScalarType(ScalarTypeForm::Boolean)) => Ok(Kind::Boolean),
            Some(CheckedNodeKind::ScalarType(ScalarTypeForm::Enum)) => {
                self.enumeration(id).map(Kind::Enum)
            }
            Some(CheckedNodeKind::BoundedDomain(BoundedDomainForm::IntegerRange)) => {
                let Some(CheckedTerm::Aggregate { members, .. }) = self.package.term(id) else {
                    return Err(Unsupported("unresolved integer bounds"));
                };
                let [min, max] = members.as_slice() else {
                    return Err(Unsupported("unresolved integer bounds"));
                };
                Ok(Kind::Integer(Interval {
                    min: self.integer_bound(min, "min")?,
                    max: self.integer_bound(max, "max")?,
                }))
            }
            _ => Err(Unsupported(
                "a field other than Boolean, bounded integer or enum",
            )),
        }
    }

    fn integer_bound(&self, term: &CheckedTerm, endpoint: &str) -> Result<i128, EmitError> {
        let CheckedTerm::Binding { name, value, .. } = term else {
            return Err(Unsupported("unresolved integer bounds"));
        };
        if name.as_ref() != endpoint {
            return Err(Unsupported("unresolved integer bounds"));
        }
        let Some(literal) = value.literal_read(self.bounds, self.storage)? else {
            return Err(Unsupported("unresolved integer bounds"));
        };
        let CheckedLiteralValue::Integer(value) = literal.value else {
            return Err(Unsupported("unresolved integer bounds"));
        };
        in_i128(&value, self.bounds, self.storage)
    }

    fn enumeration(&mut self, id: &'a CheckedNodeId) -> Result<usize, EmitError> {
        if let Some(index) = self.enums.iter().position(|entry| entry.id == id) {
            return Ok(index);
        }
        let node = checked_node(self.package, id).ok_or(Unsupported("an unresolved enum type"))?;
        let CheckedTerm::NominalBody(body) = &node.body else {
            return Err(Unsupported("an enum without checked cases"));
        };
        let (_, cases) = body
            .enum_details()
            .ok_or(Unsupported("an enum without checked cases"))?;
        let source_name = node
            .declaration
            .as_ref()
            .and_then(|decl| decl.qualified_name.last())
            .map(AsRef::<str>::as_ref)
            .unwrap_or_default();
        let index = self.enums.len();
        let rust = rust_name(source_name, "Enum", index, &mut self.types);
        let mut used = BTreeSet::new();
        let mut variants = Vec::with_capacity(cases.len());
        for (index, case) in cases.iter().enumerate() {
            self.bounds.poll()?;
            variants.push((case.as_ref(), rust_name(case, "Case", index, &mut used)));
        }
        self.enums.push(Enumeration {
            id,
            rust,
            cases: variants,
        });
        Ok(index)
    }

    /// Emit each shared expression once, in checked operand order. The allowed
    /// operations are pure and the proven ranges make arithmetic total.
    fn expression(&mut self, root: &'a CheckedNodeId) -> Result<Expression, EmitError> {
        let mut work = vec![Frame::Node(root)];
        let mut values = Vec::new();
        let mut emitted = BTreeMap::new();
        let mut active = BTreeSet::new();
        let mut visited = 0_u64;
        while let Some(frame) = work.pop() {
            visited = visited.saturating_add(1);
            self.bounds.poll()?;
            self.bounds.check(LimitKind::ValueOccurrences, visited)?;
            match frame {
                Frame::Node(id) => {
                    if let Some(value) = emitted.get(id) {
                        values.push(Expression::clone(value));
                        continue;
                    }
                    if !active.insert(id) {
                        return Err(Unsupported("recursive predicate expressions"));
                    }
                    let term = self
                        .package
                        .term(id)
                        .ok_or(Unsupported("an unresolved predicate node"))?;
                    work.push(Frame::Remember(id));
                    work.push(Frame::Term(term));
                }
                Frame::Remember(id) => {
                    let value = values
                        .last()
                        .ok_or(Unsupported("a missing predicate expression"))?;
                    emitted.insert(id, value.clone());
                    active.remove(id);
                }
                Frame::Term(CheckedTerm::Reference { target }) => work.push(Frame::Node(target)),
                Frame::Term(term @ CheckedTerm::Literal { .. }) => {
                    let (kind, tokens) = self.literal(term)?;
                    values.push(self.write(kind, tokens));
                }
                Frame::Term(CheckedTerm::Application {
                    operation,
                    arguments,
                    ..
                }) => {
                    let identity = operation
                        .identity()
                        .ok_or(Unsupported("an unresolved predicate operation"))?;
                    if identity == "filament.op.record.project" {
                        let (kind, tokens) = self.field(operation, arguments)?;
                        values.push(self.write(kind, tokens));
                        continue;
                    }
                    let op = Operator::read(identity)?;
                    if arguments.len() != op.arity() {
                        return Err(Unsupported(
                            "a predicate operator with an unexpected operand count",
                        ));
                    }
                    work.push(Frame::Apply(op));
                    work.extend(arguments.iter().rev().map(Frame::Term));
                }
                Frame::Term(_) => return Err(Unsupported("an unsupported predicate term")),
                Frame::Apply(op) => {
                    let first = values
                        .len()
                        .checked_sub(op.arity())
                        .ok_or(Unsupported("a missing predicate operand"))?;
                    let (kind, tokens) = op.apply(&values[first..])?;
                    values.truncate(first);
                    values.push(self.write(kind, tokens));
                }
            }
        }
        values
            .pop()
            .ok_or(Unsupported("a missing checked state predicate"))
    }

    fn write(&mut self, kind: Kind, tokens: TokenStream) -> Expression {
        let local = format_ident!("value_{}", self.statements.len());
        self.statements.push(quote!(let #local = #tokens;));
        Expression { kind, local }
    }

    fn field(
        &self,
        operation: &CheckedApplicationOperation,
        arguments: &[CheckedTerm],
    ) -> Result<(Kind, TokenStream), EmitError> {
        let [CheckedTerm::Reference { target }] = arguments else {
            return Err(Unsupported("a field read outside the observed record"));
        };
        let (declaration, name) = operation
            .projection_field()
            .ok()
            .flatten()
            .ok_or(Unsupported("an unresolved checked record field"))?;
        if target != self.subject || declaration != self.record {
            return Err(Unsupported("a field read outside the observed record"));
        }
        let field = self
            .fields
            .iter()
            .find(|field| field.source == name)
            .ok_or(Unsupported("an unresolved checked record field"))?;
        let rust = &field.rust;
        let code = if matches!(field.kind, Kind::Integer(_)) {
            quote!(reading.#rust as ::core::primitive::i128)
        } else {
            quote!(reading.#rust)
        };
        Ok((field.kind, code))
    }

    fn literal(&mut self, term: &'a CheckedTerm) -> Result<(Kind, TokenStream), EmitError> {
        let literal = term
            .literal_read(self.bounds, self.storage)?
            .ok_or(Unsupported("an unresolved predicate literal"))?;
        match literal.value {
            CheckedLiteralValue::Boolean(value) => Ok((Kind::Boolean, quote!(#value))),
            CheckedLiteralValue::Integer(value) => {
                let value = in_i128(&value, self.bounds, self.storage)?;
                Ok((
                    Kind::Integer(Interval {
                        min: value,
                        max: value,
                    }),
                    integer(value),
                ))
            }
            CheckedLiteralValue::Enum(case) => {
                let index = self.enumeration(literal.type_id)?;
                let entry = &self.enums[index];
                let name = &entry.rust;
                let (_, case) = entry
                    .cases
                    .iter()
                    .find(|(source, _)| *source == case)
                    .ok_or(Unsupported("an unresolved checked enum case"))?;
                Ok((Kind::Enum(index), quote!(#name::#case)))
            }
            _ => Err(Unsupported(
                "a predicate literal other than Boolean, integer or enum",
            )),
        }
    }

    fn module(&self, predicate: &Ident, clause: &str, digest: &str) -> TokenStream {
        let definitions = self.enums.iter().map(|entry| {
            let name = &entry.rust;
            let cases = entry.cases.iter().map(|(_, case)| case);
            quote! {
                #[allow(non_camel_case_types)]
                #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
                pub enum #name { #(#cases,)* }
            }
        });
        let fields = self.fields.iter().map(|field| {
            let name = &field.rust;
            let ty = match field.kind {
                Kind::Boolean => quote!(::core::primitive::bool),
                Kind::Integer(range) => native_integer(range).0,
                Kind::Enum(index) => {
                    let name = &self.enums[index].rust;
                    quote!(#name)
                }
            };
            quote!(pub #name: #ty)
        });
        let mut refusals = Vec::new();
        for field in &self.fields {
            let Kind::Integer(range) = field.kind else {
                continue;
            };
            let name = &field.rust;
            let (ty, native_min, native_max) = native_integer(range);
            if range.min != native_min {
                let minimum = integer(range.min);
                refusals.push(
                    quote!(if reading.#name < (#minimum as #ty) { return Verdict::Refused; }),
                );
            }
            if Some(range.max) != native_max {
                let maximum = integer(range.max);
                refusals.push(
                    quote!(if reading.#name > (#maximum as #ty) { return Verdict::Refused; }),
                );
            }
        }
        let statements = &self.statements;
        quote! {
            #(#definitions)*
            #[allow(non_snake_case)]
            pub struct Reading { #(#fields,)* }

            #[derive(Clone, Copy, Debug, Eq, PartialEq)]
            pub enum Verdict { Ok, Breach { position: ::core::primitive::u64 }, Refused }

            #[derive(Default)]
            pub struct Monitor { position: ::core::primitive::u64 }

            impl Monitor {
                pub const fn new() -> Self { Self { position: 0 } }

                pub fn observe(&mut self, reading: &Reading) -> Verdict {
                    let _ = reading;
                    #(#refusals)*
                    let position = self.position;
                    let Some(next) = position.checked_add(1) else { return Verdict::Refused; };
                    #(#statements)*
                    self.position = next;
                    if #predicate { Verdict::Ok } else { Verdict::Breach { position } }
                }
            }

            pub const CLAUSE: &::core::primitive::str = #clause;
            pub const PACKAGE_DIGEST: &::core::primitive::str = #digest;
        }
    }
}

enum Frame<'a> {
    Node(&'a CheckedNodeId),
    Remember(&'a CheckedNodeId),
    Term(&'a CheckedTerm),
    Apply(Operator),
}

enum Operator {
    Not,
    Negate,
    And,
    Or,
    Implies,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
}

impl Operator {
    #[ix_trace_rs::string_edge]
    fn read(identity: &str) -> Result<Self, EmitError> {
        Ok(match identity {
            "filament.op.boolean.not" => Self::Not,
            "filament.op.integer.negate" => Self::Negate,
            "filament.op.boolean.and" => Self::And,
            "filament.op.boolean.or" => Self::Or,
            "filament.op.boolean.implies" => Self::Implies,
            "filament.op.boolean.eq" | "filament.op.integer.eq" | "filament.op.enum.eq" => Self::Eq,
            "filament.op.boolean.ne" | "filament.op.integer.ne" | "filament.op.enum.ne" => Self::Ne,
            "filament.op.integer.lt" | "filament.op.enum.lt" => Self::Lt,
            "filament.op.integer.le" | "filament.op.enum.le" => Self::Le,
            "filament.op.integer.gt" | "filament.op.enum.gt" => Self::Gt,
            "filament.op.integer.ge" | "filament.op.enum.ge" => Self::Ge,
            "filament.op.integer.add" => Self::Add,
            "filament.op.integer.sub" => Self::Sub,
            "filament.op.integer.mul" => Self::Mul,
            "filament.op.function.call" => return Err(Unsupported("a helper call")),
            _ => {
                return Err(Unsupported(
                    "an operator outside the embedded state predicate fragment",
                ));
            }
        })
    }

    fn arity(&self) -> usize {
        if matches!(self, Self::Not | Self::Negate) {
            1
        } else {
            2
        }
    }

    fn apply(self, operands: &[Expression]) -> Result<(Kind, TokenStream), EmitError> {
        match operands {
            [operand] => {
                let code = &operand.local;
                match (self, operand.kind) {
                    (Self::Not, Kind::Boolean) => Ok((Kind::Boolean, quote!(!#code))),
                    (Self::Negate, Kind::Integer(range)) => {
                        let min = checked(range.max.checked_neg())?;
                        let max = checked(range.min.checked_neg())?;
                        Ok((Kind::Integer(Interval { min, max }), quote!(-#code)))
                    }
                    _ => Err(Unsupported("an unexpected unary operand type")),
                }
            }
            [left, right] => self.binary(left, right),
            _ => Err(Unsupported("an unexpected predicate operand count")),
        }
    }

    fn binary(
        self,
        left: &Expression,
        right: &Expression,
    ) -> Result<(Kind, TokenStream), EmitError> {
        let lhs = &left.local;
        let rhs = &right.local;
        let boolean = |tokens| Ok((Kind::Boolean, tokens));
        match self {
            Self::And | Self::Or | Self::Implies => {
                if !matches!((left.kind, right.kind), (Kind::Boolean, Kind::Boolean)) {
                    return Err(Unsupported("non-Boolean logical operands"));
                }
                boolean(match self {
                    Self::And => quote!(#lhs && #rhs),
                    Self::Or => quote!(#lhs || #rhs),
                    _ => quote!(!#lhs || #rhs),
                })
            }
            Self::Add | Self::Sub | Self::Mul => {
                let (Kind::Integer(left), Kind::Integer(right)) = (left.kind, right.kind) else {
                    return Err(Unsupported("non-integer arithmetic operands"));
                };
                let (min, max, code) = match self {
                    Self::Add => (
                        checked(left.min.checked_add(right.min))?,
                        checked(left.max.checked_add(right.max))?,
                        quote!(#lhs + #rhs),
                    ),
                    Self::Sub => (
                        checked(left.min.checked_sub(right.max))?,
                        checked(left.max.checked_sub(right.min))?,
                        quote!(#lhs - #rhs),
                    ),
                    _ => {
                        let [a, b, c, d] = [
                            checked(left.min.checked_mul(right.min))?,
                            checked(left.min.checked_mul(right.max))?,
                            checked(left.max.checked_mul(right.min))?,
                            checked(left.max.checked_mul(right.max))?,
                        ];
                        (
                            a.min(b).min(c).min(d),
                            a.max(b).max(c).max(d),
                            quote!(#lhs * #rhs),
                        )
                    }
                };
                Ok((Kind::Integer(Interval { min, max }), code))
            }
            _ => {
                let comparable = match (left.kind, right.kind) {
                    (Kind::Integer(_), Kind::Integer(_)) => true,
                    (Kind::Enum(left), Kind::Enum(right)) => left == right,
                    (Kind::Boolean, Kind::Boolean) => matches!(self, Self::Eq | Self::Ne),
                    _ => false,
                };
                if !comparable {
                    return Err(Unsupported("incompatible comparison operands"));
                }
                boolean(match self {
                    Self::Eq => quote!(#lhs == #rhs),
                    Self::Ne => quote!(#lhs != #rhs),
                    Self::Lt => quote!(#lhs < #rhs),
                    Self::Le => quote!(#lhs <= #rhs),
                    Self::Gt => quote!(#lhs > #rhs),
                    Self::Ge => quote!(#lhs >= #rhs),
                    _ => return Err(Unsupported("an unexpected binary predicate operator")),
                })
            }
        }
    }
}

fn checked(value: Option<i128>) -> Result<i128, EmitError> {
    value.ok_or(Unsupported(
        "integer arithmetic bounds that can overflow i128",
    ))
}

fn checked_node<'a>(
    package: &'a CheckedPackageV2,
    id: &CheckedNodeId,
) -> Option<&'a CheckedSemanticNodeV2> {
    let resolved = package.structural_key(id)?;
    let position = package
        .structural_keys()
        .iter()
        .position(|key| std::ptr::eq(key.as_ref(), resolved))?;
    package.resolved_graph().nodes.get(position)
}

fn in_i128(
    value: &filament_exact::Integer,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<i128, EmitError> {
    if value.magnitude_bits() > 128 {
        return checked(None);
    }
    checked(
        value
            .to_decimal_text(bounds, storage)?
            .as_str()
            .parse()
            .ok(),
    )
}

fn integer(value: i128) -> TokenStream {
    match value {
        i128::MIN => quote!(::core::primitive::i128::MIN),
        negative if negative < 0 => {
            let magnitude = Literal::i128_suffixed(-negative);
            quote!(-#magnitude)
        }
        nonnegative => {
            let literal = Literal::i128_suffixed(nonnegative);
            quote!(#literal)
        }
    }
}

fn native_integer(range: Interval) -> (TokenStream, i128, Option<i128>) {
    if range.min >= 0 {
        for (ty, max) in [
            (quote!(::core::primitive::u8), i128::from(u8::MAX)),
            (quote!(::core::primitive::u16), i128::from(u16::MAX)),
            (quote!(::core::primitive::u32), i128::from(u32::MAX)),
            (quote!(::core::primitive::u64), i128::from(u64::MAX)),
        ] {
            if range.max <= max {
                return (ty, 0, Some(max));
            }
        }
        return (quote!(::core::primitive::u128), 0, None);
    }
    for (ty, min, max) in [
        (
            quote!(::core::primitive::i8),
            i128::from(i8::MIN),
            i128::from(i8::MAX),
        ),
        (
            quote!(::core::primitive::i16),
            i128::from(i16::MIN),
            i128::from(i16::MAX),
        ),
        (
            quote!(::core::primitive::i32),
            i128::from(i32::MIN),
            i128::from(i32::MAX),
        ),
        (
            quote!(::core::primitive::i64),
            i128::from(i64::MIN),
            i128::from(i64::MAX),
        ),
    ] {
        if range.min >= min && range.max <= max {
            return (ty, min, Some(max));
        }
    }
    (quote!(::core::primitive::i128), i128::MIN, Some(i128::MAX))
}

fn rust_name(name: &str, fallback: &str, index: usize, used: &mut BTreeSet<String>) -> Ident {
    let raw = || syn::parse_str::<Ident>(&format!("r#{name}"));
    // syn's identifier parser does not reserve the Rust 2024 keyword gen.
    let ident = if name == "gen" {
        raw()
    } else {
        syn::parse_str::<Ident>(name).or_else(|_| raw())
    };
    if let Ok(ident) = ident {
        let key = ident.to_string();
        if used.insert(key.strip_prefix("r#").unwrap_or(&key).to_owned()) {
            return ident;
        }
    }
    for suffix in 0usize.. {
        let name = format!("{fallback}_{index}_{suffix}");
        if used.insert(name.clone()) {
            return format_ident!("{name}");
        }
    }
    unreachable!("the number of Rust identifiers is bounded by the checked package")
}
