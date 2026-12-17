//! Shared page and field presence classification and reference validation.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::expr::compute;
use crate::ir::catalog::{page_locations, spec_family, CatalogPageInfo, PageLocation, SpecFamily};
use crate::ir::enums::EntryValue;
use crate::ir::field_meta::{parse_condition_literal_str, InlineEnumBlock, PresentWhen};
use crate::ir::pages::{ContentSwitchDesc, PageField, PageSchema};
pub use crate::ir::presence::{
    EmittedContentSwitch, EmittedEquals, EmittedLoc, EmittedPresence, EmittedSwitchBound, Settling,
};
use crate::ir::schema_kinds::normalize_path;
use crate::ir::version::applicable_revs;

/// The error context every generation error carries: the schema (file path
/// when known, else the page id), the dependent field, and the reference
/// when one is involved.
fn schema_label(page_id: &str, path: Option<&str>) -> String {
    path.map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
        .unwrap_or_else(|| page_id.to_string())
}

// Labels vary between CLI diagnostics and generated Markdown. Reference
// matching always reads the original catalog paths, never their display form.
struct PresenceContext<'a> {
    info: &'a BTreeMap<String, CatalogPageInfo>,
    render_label: &'a dyn Fn(&str, Option<&str>) -> String,
}

impl PresenceContext<'_> {
    fn label(&self, page_id: &str) -> String {
        (self.render_label)(
            page_id,
            self.info.get(page_id).and_then(|info| info.path.as_deref()),
        )
    }
}

fn err(
    context: &PresenceContext<'_>,
    page: &PageLocation,
    field: &str,
    reference: Option<&str>,
    reason: &str,
) -> String {
    match reference {
        Some(reference) => format!(
            "{}: field {}: reference {reference:?}: {reason}",
            context.label(&page.schema.id),
            field
        ),
        None => format!(
            "{}: field {}: {reason}",
            context.label(&page.schema.id),
            field
        ),
    }
}

// ─── path parsing ──────────────────────────────────────────────────────────

/// A parsed reference path: optional page qualifier, field name, optional
/// bracket selector.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RefPath {
    qualifier: Option<String>,
    name: String,
    selector: Option<String>,
}

fn valid_ident(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn parse_ref_path(text: &str) -> Result<RefPath, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("empty reference path".to_string());
    }
    let (base, selector) = match text.find('[') {
        Some(open) => {
            if !text.ends_with(']') || text[open + 1..].contains('[') {
                return Err(format!("malformed instance selector in {text:?}"));
            }
            let selector = &text[open + 1..text.len() - 1];
            if selector.is_empty() || selector.contains(']') {
                return Err(format!("malformed instance selector in {text:?}"));
            }
            (&text[..open], Some(selector.to_string()))
        }
        None => (text, None),
    };
    let parts: Vec<&str> = base.split('.').collect();
    if parts.len() > 2 || parts.iter().any(|part| !valid_ident(part)) {
        return Err(format!("malformed reference path {text:?}"));
    }
    Ok(RefPath {
        qualifier: (parts.len() == 2).then(|| parts[0].to_string()),
        name: parts[parts.len() - 1].to_string(),
        selector,
    })
}

// ─── condition syntax classification ───────────────────────────────────────

/// Recursive-descent syntax tree. OR is lower precedence than AND; grouping
/// changes precedence. Leaves are classified/resolved by the shared classifier.
enum ConditionExpr {
    Compare {
        path: String,
        op: String,
        expected: u64,
    },
    All(Vec<ConditionExpr>),
    Any(Vec<ConditionExpr>),
    PassiveUnknown(String),
    Unsupported,
}
struct ConditionParser<'a> {
    text: &'a str,
    pos: usize,
}
impl<'a> ConditionParser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }
    fn ws(&mut self) {
        self.pos += self.rest().len() - self.rest().trim_start().len();
    }
    fn eat(&mut self, token: &str) -> bool {
        self.ws();
        if self.rest().starts_with(token) {
            self.pos += token.len();
            true
        } else {
            false
        }
    }
    fn parse(text: &'a str) -> Result<ConditionExpr, String> {
        let mut parser = Self { text, pos: 0 };
        let tree = parser.or()?;
        parser.ws();
        if !parser.rest().is_empty() {
            return Err(format!("unexpected condition text {:?}", parser.rest()));
        }
        Ok(tree)
    }
    fn or(&mut self) -> Result<ConditionExpr, String> {
        let mut parts = vec![self.and()?];
        while self.eat("||") {
            parts.push(self.and()?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap()
        } else {
            ConditionExpr::Any(parts)
        })
    }
    fn and(&mut self) -> Result<ConditionExpr, String> {
        let mut parts = vec![self.atom()?];
        while self.eat("&&") {
            parts.push(self.atom()?);
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap()
        } else {
            ConditionExpr::All(parts)
        })
    }
    fn atom(&mut self) -> Result<ConditionExpr, String> {
        if self.eat("(") {
            let tree = self.or()?;
            if !self.eat(")") {
                return Err("missing closing parenthesis".into());
            }
            return Ok(tree);
        }
        if self.rest().starts_with("unresolved(") || self.rest().starts_with("unresolved (") {
            self.eat("unresolved");
            if !self.eat("(") {
                return Err("unresolved requires a reason".into());
            }
            self.ws();
            let mut stream = serde_json::Deserializer::from_str(self.rest()).into_iter::<String>();
            let reason = stream
                .next()
                .ok_or("unresolved requires a quoted reason")?
                .map_err(|e| format!("invalid unresolved reason: {e}"))?;
            self.pos += stream.byte_offset();
            if reason.is_empty() || !self.eat(")") {
                return Err(
                    "unresolved requires a nonempty quoted reason and closing parenthesis".into(),
                );
            }
            return Ok(ConditionExpr::PassiveUnknown(reason));
        }
        self.ws();
        let start = self.pos;
        while self
            .rest()
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace() && !"=!<>&|()".contains(c))
        {
            self.pos += self.rest().chars().next().unwrap().len_utf8();
        }
        let path = self.text[start..self.pos].to_string();
        if path.is_empty() {
            return Err("expected condition operand".into());
        }
        let op = ["==", "!=", ">=", "<=", ">", "<"]
            .into_iter()
            .find(|op| self.eat(op));
        let Some(op) = op else {
            // Legacy well-formed expressions outside this grammar remain
            // opaque: consume the rest of the whole expression so no
            // structural text is left to parse and the classifier keeps
            // returning Unsupported { expr } for the full condition.
            self.pos = self.text.len();
            return Ok(ConditionExpr::Unsupported);
        };
        self.ws();
        let start = self.pos;
        while self
            .rest()
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace() && !"&|()".contains(c))
        {
            self.pos += self.rest().chars().next().unwrap().len_utf8();
        }
        let literal = &self.text[start..self.pos];
        let expected = parse_condition_literal_str(literal)
            .ok_or_else(|| format!("literal {literal:?} is not true/false/decimal/0x-hex"))?;
        Ok(ConditionExpr::Compare {
            path,
            op: op.into(),
            expected,
        })
    }
}

// ─── reference resolution ──────────────────────────────────────────────────

/// Whether a page answers a reference qualifier: the schema id, or the
/// normalized root file stem (SFF-8636 and CMIS page schemas qualify
/// references by snake-cased file stem, SFF-8472 by its snake schema ids).
fn page_matches_qualifier(
    page: &PageLocation,
    info: &BTreeMap<String, CatalogPageInfo>,
    qualifier: &str,
) -> bool {
    if page.schema.id == qualifier {
        return true;
    }
    let path_str = info
        .get(&page.schema.id)
        .and_then(|page_info| page_info.path.as_deref())
        .or_else(|| page.schema.source_path.as_deref().and_then(|p| p.to_str()));
    path_str
        .map(|path| {
            Path::new(path)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| stem.replace('-', "_") == qualifier)
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

/// Resolve one prerequisite reference to its concrete location shape.
struct ResolvedRef<'a> {
    page_index: usize,
    field: &'a PageField,
    loc: EmittedLoc,
    bit_offset: u32,
    bit_width: u32,
}

fn resolve_reference<'a>(
    pages: &'a [PageLocation],
    dependent: &PageLocation,
    info: &BTreeMap<String, CatalogPageInfo>,
    reference: &str,
) -> Result<ResolvedRef<'a>, String> {
    let path = parse_ref_path(reference)?;
    let page_index = match &path.qualifier {
        // The unqualified branch selects the dependent's own page by exact
        // schema id; the validator rejects duplicate page ids before
        // classification runs, so at most one page can match here.
        None => pages
            .iter()
            .position(|p| p.schema.id == dependent.schema.id)
            .ok_or_else(|| format!("unknown page {:?}", dependent.schema.id))?,
        // A qualifier can be answered by more than one page — one page's
        // schema id can equal another page's snake-cased file stem — so
        // collect every match: zero is an unknown page, more than one an
        // ambiguous reference, never a silent first-match pick.
        Some(qualifier) => {
            let matching: Vec<usize> = pages
                .iter()
                .enumerate()
                .filter(|(_, page)| page_matches_qualifier(page, info, qualifier))
                .map(|(index, _)| index)
                .collect();
            match matching.as_slice() {
                [] => return Err(format!("unknown page {qualifier:?}")),
                [page_index] => *page_index,
                _ => {
                    let ids: Vec<&str> = matching
                        .iter()
                        .map(|&index| pages[index].schema.id.as_str())
                        .collect();
                    return Err(format!(
                        "ambiguous page qualifier {qualifier:?}: matches pages {}",
                        ids.join(", ")
                    ));
                }
            }
        }
    };
    let page = &pages[page_index];
    let field = page
        .schema
        .fields
        .iter()
        .find(|f| f.name == path.name)
        .ok_or_else(|| format!("unknown field reference {reference:?}"))?;
    let (offset, bit_offset) = match &path.selector {
        None => {
            if field.instances.is_some() {
                return Err(format!(
                    "selects no instance of the instanced field {:?}",
                    field.name
                ));
            }
            (field.resolve_offset(None)?, field.bit_offset.unwrap_or(0))
        }
        Some(selector) => {
            let instances = field.instances.as_ref().ok_or_else(|| {
                format!(
                    "selects an instance, but field {:?} has no instances",
                    field.name
                )
            })?;
            // Numeric selectors use the declared instance index, not a bit
            // position; named selectors still resolve through enum_inline.
            let matching: Vec<i64> = if selector.bytes().all(|b| b.is_ascii_digit()) {
                vec![selector
                    .parse()
                    .map_err(|_| format!("instance index {selector:?} overflows"))?]
            } else {
                let enum_inline = field.enum_inline.as_ref().ok_or_else(|| {
                    format!(
                        "reference {reference:?} selects an instance, but field {:?} has no enum_inline",
                        field.name
                    )
                })?;
                if !matches!(enum_inline, InlineEnumBlock::Entries(_)) {
                    return Err(format!(
                        "reference {reference:?} selects an instance, but field {:?} has no enum_inline",
                        field.name
                    ));
                }
                enum_inline
                    .valid_entries()
                    .filter(|entry| entry.name == *selector)
                    .filter_map(|entry| match entry.value {
                        EntryValue::Single(v) => i64::try_from(v).ok(),
                        EntryValue::Range { .. } => None,
                    })
                    .collect()
            };
            match matching.as_slice() {
                [] => {
                    return Err(format!(
                        "enum_inline name {selector:?} not found on field {:?}",
                        field.name
                    ))
                }
                [value] => {
                    let value = *value;
                    if value < instances.start || value > instances.end {
                        return Err(format!(
                            "instance selector {selector:?} (value {value}) is outside the \
                             instances {}..={} of field {:?}",
                            instances.start, instances.end, field.name
                        ));
                    }
                    let offset = match &field.offset_expr {
                        Some(expr) => {
                            compute(expr, &instances.index, value).map_err(|e| e.to_string())?
                        }
                        None => field.resolve_offset(None)?,
                    };
                    let bit = match &field.bit_offset_expr {
                        Some(expr) => {
                            compute(expr, &instances.index, value).map_err(|e| e.to_string())?
                        }
                        None => i64::from(field.bit_offset.unwrap_or(0)),
                    };
                    (
                        offset,
                        u32::try_from(bit.max(0)).map_err(|_| "bit offset overflow".to_string())?,
                    )
                }
                _ => {
                    return Err(format!(
                        "enum_inline name {selector:?} is ambiguous on field {:?}",
                        field.name
                    ))
                }
            }
        }
    };
    let len = u16::try_from(field.size_bytes.unwrap_or(1)).unwrap_or(u16::MAX);
    let loc = EmittedLoc {
        address: page.address,
        page: page.page,
        offset: u16::try_from(offset)
            .map_err(|_| format!("offset overflow in reference {reference:?}"))?,
        len,
    };
    let bit_width = field.effective_bit_width();
    Ok(ResolvedRef {
        page_index,
        field,
        loc,
        bit_offset,
        bit_width,
    })
}

/// Resolve a field's content_switch declaration onto its page location.
fn resolve_content_switch(
    page: &PageLocation,
    desc: &ContentSwitchDesc,
) -> Result<EmittedContentSwitch, String> {
    let [start, end] = desc.data_range;
    if end < start || end > 255 {
        return Err(format!(
            "content_switch data_range [{start}, {end}] is malformed"
        ));
    }
    let mut bound = Vec::with_capacity(desc.bound.len());
    for entry in &desc.bound {
        let settling = match entry.settling.as_str() {
            "tnack_advertised" => Settling::TnackAdvertised,
            "tddcs" => Settling::Tddcs,
            other => {
                return Err(format!(
                    "unknown settling {other:?}; expected tnack_advertised or tddcs"
                ))
            }
        };
        bound.push(EmittedSwitchBound {
            since: Some(entry.since),
            settling,
        });
    }
    Ok(EmittedContentSwitch {
        data: EmittedLoc {
            address: page.address,
            page: page.page,
            offset: u16::try_from(start).map_err(|_| "data_range start overflow".to_string())?,
            len: u16::try_from(end - start + 1)
                .map_err(|_| "data_range length overflow".to_string())?,
        },
        bound,
    })
}

// ─── classification ────────────────────────────────────────────────────────

/// Classify every field-level condition of every page. The returned map is
/// keyed by (page schema id, field name); fields without a condition are
/// absent from it (Unconditional by omission).
pub(crate) fn classify_presence(
    pages: &[PageLocation],
    family: &SpecFamily,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<BTreeMap<(String, String), EmittedPresence>, String> {
    classify_presence_with_context(
        pages,
        family,
        &PresenceContext {
            info,
            render_label: &schema_label,
        },
    )
}

type BindingConditions = BTreeMap<(String, String, usize, Option<String>), BindingCondition>;

pub(crate) struct BindingCondition {
    pub(crate) condition: EmittedPresence,
    pub(crate) guard: Option<EmittedPresence>,
}

/// Classify binding advertisements once per interpretation. These use the raw
/// catalog for prerequisites, not other unified bindings.
pub(crate) fn classify_binding_presence(
    pages: &[PageLocation],
    family: &SpecFamily,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<BindingConditions, String> {
    let context = PresenceContext {
        info,
        render_label: &schema_label,
    };
    let mut classified = BTreeMap::new();
    for (index, page) in pages.iter().enumerate() {
        for field in &page.schema.fields {
            let Some(provides) = &field.provides else {
                continue;
            };
            for (interpretation, (_, mapping)) in provides.bindings().enumerate() {
                let Some(binding) = mapping else { continue };
                for (name, raw, guard) in binding
                    .present_when
                    .iter()
                    .map(|raw| (None, raw, None))
                    .chain(binding.evidence.iter().map(|rule| {
                        (
                            Some(rule.name.clone()),
                            &rule.when,
                            rule.guard_before.as_ref().map(|g| &g.when),
                        )
                    }))
                {
                    let classify = |raw| {
                        let condition = classify_binding_condition(
                            pages,
                            index,
                            family,
                            &context,
                            &field.name,
                            raw,
                        )?;
                        check_binding_condition(
                            pages,
                            page,
                            &context,
                            field,
                            &condition,
                            name.is_some(),
                        )?;
                        Ok::<_, String>(condition)
                    };
                    let condition = classify(raw)?;
                    let guard = guard.map(classify).transpose()?;
                    classified.insert(
                        (
                            page.schema.id.clone(),
                            field.name.clone(),
                            interpretation,
                            name,
                        ),
                        BindingCondition { condition, guard },
                    );
                }
            }
        }
    }
    Ok(classified)
}

// A binding can conjunct passive expressions reused through YAML aliases.
// The compiled condition is the same AND used by the scalar grammar.
fn classify_binding_condition(
    pages: &[PageLocation],
    index: usize,
    family: &SpecFamily,
    context: &PresenceContext<'_>,
    field_name: &str,
    raw: &PresentWhen,
) -> Result<EmittedPresence, String> {
    if let PresentWhen::All(parts) = raw {
        if parts.is_empty() {
            return Err(err(
                context,
                &pages[index],
                field_name,
                None,
                "empty binding condition",
            ));
        }
        return parts
            .iter()
            .map(|part| classify_binding_condition(pages, index, family, context, field_name, part))
            .collect::<Result<Vec<_>, _>>()
            .map(EmittedPresence::All);
    }
    classify_condition(pages, index, family, context, field_name, raw)
}

fn check_binding_condition(
    pages: &[PageLocation],
    page: &PageLocation,
    context: &PresenceContext<'_>,
    field: &PageField,
    condition: &EmittedPresence,
    evidence: bool,
) -> Result<(), String> {
    let key = if evidence {
        "provides.evidence"
    } else {
        "provides.present_when"
    };
    match condition {
        EmittedPresence::All(parts) | EmittedPresence::Any(parts) => {
            for part in parts {
                check_binding_condition(pages, page, context, field, part, evidence)?;
            }
        }
        EmittedPresence::Equals(p)
        | EmittedPresence::Compare {
            prerequisite: p, ..
        } => {
            let referenced = resolve_reference(pages, page, context.info, &p.field)
                .map_err(|reason| err(context, page, &field.name, Some(&p.field), &reason))?;
            if !evidence
                && pages[referenced.page_index].schema.id == page.schema.id
                && referenced.field.name == field.name
            {
                return Err(err(
                    context,
                    page,
                    &field.name,
                    Some(&p.field),
                    "provides.present_when cannot depend on its own payload",
                ));
            }
            if p.content_switch.is_some() || !scalar_code_kind(p.kind, p.bit_width) {
                return Err(err(
                    context,
                    page,
                    &field.name,
                    Some(&p.field),
                    &format!("{key} requires a passive scalar prerequisite"),
                ));
            }
        }
        _ => {
            return Err(err(
                context,
                page,
                &field.name,
                None,
                &format!("{key} must be a passive scalar condition"),
            ))
        }
    }
    Ok(())
}

pub(crate) fn scalar_code_kind(kind: &str, width: u32) -> bool {
    width > 0 && width <= 64 && !matches!(kind, "Ascii" | "Bytes" | "Bitmap" | "Composite")
}

/// Classify page-level (`@page`), bank-limit (`@bank`, `@extra`), and
/// field-level presence directly over borrowed `&[PageLocation]` without
/// cloning pages or injecting synthetic placeholder fields.
fn classify_presence_with_context(
    pages: &[PageLocation],
    family: &SpecFamily,
    context: &PresenceContext<'_>,
) -> Result<BTreeMap<(String, String), EmittedPresence>, String> {
    let mut classified = BTreeMap::new();
    let mut edges: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();

    for (index, page) in pages.iter().enumerate() {
        let page_id = &page.schema.id;
        for field in &page.schema.fields {
            if let Some(raw) = &field.present_when {
                let presence = classify_condition(pages, index, family, context, &field.name, raw)?;
                classified.insert((page_id.clone(), field.name.clone()), presence);
            }
        }
        if let Some(raw) = &page.schema.present_when {
            let presence = classify_condition(pages, index, family, context, "@page", raw)?;
            classified.insert((page_id.clone(), "@page".into()), presence);
        }
        if page.banked {
            let limits = page
                .schema
                .bank_limits
                .as_ref()
                .ok_or_else(|| format!("{page_id}: banked page without bank_limits"))?;
            let bank_raw = PresentWhen::Expr(format!("{} == 0", limits.field));
            let bank_presence =
                classify_condition(pages, index, family, context, "@bank", &bank_raw)?;
            classified.insert((page_id.clone(), "@bank".into()), bank_presence);
            if let Some(extra) = &limits.extended {
                let extra_raw = PresentWhen::Expr(format!("{} == 0", extra.field));
                let extra_presence =
                    classify_condition(pages, index, family, context, "@extra", &extra_raw)?;
                classified.insert((page_id.clone(), "@extra".into()), extra_presence);
            }
        }
    }

    // Include implicit field -> owning page edges: an advertisement on a
    // conditional or banked page cannot be acquired before that page is admitted.
    for page in pages {
        let page_id = &page.schema.id;
        let has_page_gate = page.schema.present_when.is_some() || page.banked;
        for field in &page.schema.fields {
            let key = (page_id.clone(), field.name.clone());
            let mut targets = Vec::new();
            if has_page_gate {
                targets.push((page_id.clone(), "@page".into()));
            }
            if let Some(presence) = classified.get(&key) {
                collect_edges(presence, page, pages, context.info, &mut targets)?;
            }
            edges.insert(key, targets);
        }
        if has_page_gate {
            let key = (page_id.clone(), "@page".into());
            let mut targets = Vec::new();
            if page.banked {
                targets.push((page_id.clone(), "@bank".into()));
                if page
                    .schema
                    .bank_limits
                    .as_ref()
                    .is_some_and(|l| l.extended.is_some())
                {
                    targets.push((page_id.clone(), "@extra".into()));
                }
            }
            if let Some(presence) = classified.get(&key) {
                collect_edges(presence, page, pages, context.info, &mut targets)?;
            }
            edges.insert(key, targets);
        }
        if page.banked {
            for label in ["@bank", "@extra"] {
                let key = (page_id.clone(), label.into());
                if let Some(presence) = classified.get(&key) {
                    let mut targets = Vec::new();
                    collect_edges(presence, page, pages, context.info, &mut targets)?;
                    edges.insert(key, targets);
                }
            }
        }
    }

    fn visit(
        node: &(String, String),
        edges: &BTreeMap<(String, String), Vec<(String, String)>>,
        stack: &mut BTreeSet<(String, String)>,
        done: &mut BTreeSet<(String, String)>,
    ) -> Result<(), String> {
        if done.contains(node) {
            return Ok(());
        }
        if !stack.insert(node.clone()) {
            return Err(format!(
                "present_when references form a cycle at {}::{}",
                node.0, node.1
            ));
        }
        for target in edges.get(node).into_iter().flatten() {
            visit(target, edges, stack, done)?;
        }
        stack.remove(node);
        done.insert(node.clone());
        Ok(())
    }
    let mut done = BTreeSet::new();
    for key in edges.keys() {
        visit(key, &edges, &mut BTreeSet::new(), &mut done)?;
    }
    Ok(classified)
}

fn collect_edges(
    p: &EmittedPresence,
    page: &PageLocation,
    pages: &[PageLocation],
    info: &BTreeMap<String, CatalogPageInfo>,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    match p {
        EmittedPresence::Equals(e)
        | EmittedPresence::Compare {
            prerequisite: e, ..
        } => {
            let r = resolve_reference(pages, page, info, &e.field)?;
            out.push((
                pages[r.page_index].schema.id.clone(),
                referenced_field_name(&e.field),
            ));
        }
        EmittedPresence::All(parts) | EmittedPresence::Any(parts) => {
            for p in parts {
                collect_edges(p, page, pages, info, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn classify_condition(
    pages: &[PageLocation],
    index: usize,
    family: &SpecFamily,
    context: &PresenceContext<'_>,
    field_name: &str,
    raw: &PresentWhen,
) -> Result<EmittedPresence, String> {
    let page = &pages[index];
    match raw {
        PresentWhen::Malformed { reason, .. } => Err(err(context, page, field_name, None, reason)),
        PresentWhen::All(_) => Err(err(
            context,
            page,
            field_name,
            None,
            &format!(
                "present_when is neither a mapping nor a string (including explicit null): {raw:?}"
            ),
        )),
        PresentWhen::MapUnsupported { .. } => Ok(EmittedPresence::Unsupported {
            expr: raw.render_verbatim(),
        }),
        PresentWhen::MapEquals {
            field: path,
            equals,
            ..
        } => {
            let expected = equals.parse_u64().ok_or_else(|| {
                err(
                    context,
                    page,
                    field_name,
                    Some(path),
                    &format!(
                        "literal {} is not true/false/decimal/0x-hex",
                        equals.raw_debug()
                    ),
                )
            })?;
            classify_comparison(
                pages, index, family, context, field_name, path, expected, "==",
            )
        }
        PresentWhen::Expr(text) => {
            let tree = ConditionParser::parse(text)
                .map_err(|reason| err(context, page, field_name, None, &reason))?;
            classify_tree(pages, index, family, context, field_name, tree, text)
        }
    }
}

fn classify_tree(
    pages: &[PageLocation],
    index: usize,
    family: &SpecFamily,
    context: &PresenceContext<'_>,
    field_name: &str,
    tree: ConditionExpr,
    text: &str,
) -> Result<EmittedPresence, String> {
    let tree_is_any = matches!(tree, ConditionExpr::Any(_));
    match tree {
        ConditionExpr::All(parts) | ConditionExpr::Any(parts) => {
            let parts = parts
                .into_iter()
                .map(|p| classify_tree(pages, index, family, context, field_name, p, text))
                .collect::<Result<Vec<_>, _>>()?;
            if parts
                .iter()
                .any(|p| matches!(p, EmittedPresence::Unsupported { .. }))
            {
                return Ok(EmittedPresence::Unsupported { expr: text.into() });
            }
            Ok(if tree_is_any {
                EmittedPresence::Any(parts)
            } else {
                EmittedPresence::All(parts)
            })
        }
        ConditionExpr::PassiveUnknown(reason) => Ok(EmittedPresence::PassiveUnknown { reason }),
        ConditionExpr::Unsupported => Ok(EmittedPresence::Unsupported { expr: text.into() }),
        // A group with any opaque operand is itself opaque (c52-a5 § 2.2:
        // anything else stays Unsupported).
        ConditionExpr::Compare { path, op, expected } => classify_comparison(
            pages, index, family, context, field_name, &path, expected, &op,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_comparison(
    pages: &[PageLocation],
    index: usize,
    family: &SpecFamily,
    context: &PresenceContext<'_>,
    field_name: &str,
    path: &str,
    expected: u64,
    op: &str,
) -> Result<EmittedPresence, String> {
    let page = &pages[index];
    let resolved = resolve_reference(pages, page, context.info, path)
        .map_err(|reason| err(context, page, field_name, Some(path), &reason))?;
    let p = finish_equals(
        pages, index, family, context, field_name, path, expected, resolved,
    )?;
    if op == "==" {
        Ok(p)
    } else if let EmittedPresence::Equals(prerequisite) = p {
        Ok(EmittedPresence::Compare {
            prerequisite,
            op: op.into(),
        })
    } else {
        unreachable!()
    }
}

/// The bare field name of a reference path (qualifier and selector stripped).
fn referenced_field_name(reference: &str) -> String {
    let base = reference.split('[').next().unwrap_or(reference);
    base.rsplit('.').next().unwrap_or(base).to_string()
}

/// Assemble the Equals presence for a resolved reference, validating the
/// literal against the prerequisite's width and carrying the referenced
/// field's content-switch metadata and applicability.
#[allow(clippy::too_many_arguments)]
fn finish_equals(
    pages: &[PageLocation],
    page_index: usize,
    family: &SpecFamily,
    context: &PresenceContext<'_>,
    field_name: &str,
    path: &str,
    expected: u64,
    resolved: ResolvedRef<'_>,
) -> Result<EmittedPresence, String> {
    let page = &pages[page_index];
    if resolved.bit_width < 64 && expected >> resolved.bit_width != 0 {
        return Err(err(
            context,
            page,
            field_name,
            Some(path),
            &format!(
                "expected value {expected} does not fit the prerequisite's {} bits",
                resolved.bit_width
            ),
        ));
    }
    let referenced_page = &pages[resolved.page_index];
    let content_switch = resolved
        .field
        .content_switch
        .as_ref()
        .map(|desc| {
            resolve_content_switch(referenced_page, desc).map_err(|reason| {
                err(
                    context,
                    page,
                    field_name,
                    Some(path),
                    &format!("referenced field carries {reason}"),
                )
            })
        })
        .transpose()?;
    // Applicability of the prerequisite across the family's revision table
    // (multi-revision families); single-revision families keep an empty set
    // and skip the per-span check, mirroring derive_field_rows' span model.
    let applicable = if family.single_rev() {
        BTreeSet::new()
    } else {
        applicable_revs(resolved.field, family.rev_domain())
    };
    Ok(EmittedPresence::Equals(EmittedEquals {
        field: path.to_string(),
        loc: resolved.loc,
        banked: referenced_page.banked,
        kind: resolved.field.ty.catalog_kind_name(),
        bit_offset: resolved.bit_offset,
        bit_width: resolved.bit_width,
        expected,
        content_switch,
        applicable,
    }))
}

/// The owning namespace of a schema file: the first path component below
/// the schemas root (the spec directory that owns the file). The single
/// owner of this rule; the Markdown tree emitter's `spec_of` grouping
/// delegates to it so schema ownership can never drift between the docs
/// tree and validation. `None` when the file is not under the root.
pub fn namespace_of(schemas_root: &Path, path: &Path) -> Option<String> {
    let norm_root = normalize_path(schemas_root);
    let norm_path = normalize_path(path);
    norm_path
        .strip_prefix(&norm_root)
        .ok()
        .and_then(|rel| rel.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
}

/// Classify one family spec's schemas (locate → classify). The per-namespace
/// entry point below calls this once per owning namespace that has a
/// [`SpecFamily`], so every `--lang` run rejects malformed or unresolvable
/// conditions, not only the catalog emitters.
pub fn validate_presence(
    schemas: &[PageSchema],
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<(), String> {
    validate_presence_with_context(
        schemas,
        spec,
        &PresenceContext {
            info,
            render_label: &schema_label,
        },
    )
}

fn validate_presence_with_context(
    schemas: &[PageSchema],
    spec: &str,
    context: &PresenceContext<'_>,
) -> Result<(), String> {
    let family = spec_family(spec)
        .ok_or_else(|| format!("presence classification does not know spec {spec:?}"))?;
    let pages = page_locations(schemas, spec, context.info)?;
    classify_presence_with_context(&pages, family, context)?;
    Ok(())
}

/// Validate page- and field-level presence conditions for every loaded page
/// schema, grouped by OWNING namespace — the spec directory that owns the file,
/// not the requested `--spec`. A supplement run (e.g. `--spec c-cmis-1.4`)
/// imports `../cmis/_index.yaml`; those pages classify under their own
/// family, with their own namespace's pages as the resolution context —
/// the same input set a `--spec cmis` run classifies. A namespace without a
/// [`SpecFamily`] has no revision model to classify against, so its pages
/// may not declare page-level or field-level `present_when` at all; a
/// declaration is an explicit error naming the namespace and page (and field,
/// when field-level). Runs with `--spec` omitted validate exactly the same way.
pub fn validate_presence_by_namespace(
    schemas_root: &Path,
    page_pairs: &[(std::path::PathBuf, PageSchema)],
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<(), String> {
    validate_presence_by_namespace_with_labels(schemas_root, page_pairs, info, &schema_label)
}

pub(crate) fn validate_presence_by_namespace_with_labels(
    schemas_root: &Path,
    page_pairs: &[(std::path::PathBuf, PageSchema)],
    info: &BTreeMap<String, CatalogPageInfo>,
    render_label: &dyn Fn(&str, Option<&str>) -> String,
) -> Result<(), String> {
    let context = PresenceContext { info, render_label };
    let mut by_namespace: BTreeMap<String, Vec<&PageSchema>> = BTreeMap::new();
    for (path, schema) in page_pairs {
        let namespace = namespace_of(schemas_root, path).unwrap_or_else(|| "ungrouped".to_string());
        by_namespace.entry(namespace).or_default().push(schema);
    }

    for (namespace, schemas) in &by_namespace {
        if spec_family(namespace).is_some() {
            let owned: Vec<PageSchema> = schemas.iter().map(|s| (*s).clone()).collect();
            validate_presence_with_context(&owned, namespace, &context)?;
            continue;
        }
        for schema in schemas {
            if schema.present_when.is_some() {
                let label = context.label(&schema.id);
                return Err(format!(
                    "namespace {namespace:?} has no presence family (SpecFamily), so \
                     presence conditions are not supported for this namespace, but page \
                     {} ({label}) declares present_when",
                    schema.id
                ));
            }
            for field in &schema.fields {
                if field.present_when.is_some() {
                    let label = context.label(&schema.id);
                    return Err(format!(
                        "namespace {namespace:?} has no presence family (SpecFamily), so \
                         presence conditions are not supported for this namespace, but page \
                         {} ({label}) field {:?} declares present_when",
                        schema.id, field.name
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::pages::parse_page_schema;
    use std::path::PathBuf;

    fn page_info(path: &str) -> CatalogPageInfo {
        CatalogPageInfo {
            banked: false,
            page_select: None,
            path: Some(path.to_string()),
        }
    }

    #[test]
    fn non_spec_family_rejects_page_level_present_when() {
        let page = parse_page_schema(
            "schema: openxcvr.page.v1\n\
             kind: page\n\
             id: SuppGatedPage\n\
             title: Supplement Gated Page\n\
             page_address: 30h\n\
             present_when: \"plain == 1\"\n\
             fields:\n\
               - { name: val, offset: 128, type: u8 }\n",
        )
        .unwrap();
        let root = Path::new("schemas");
        let path = PathBuf::from("schemas/supplement-1.0/page-30h.yaml");
        let mut info = BTreeMap::new();
        info.insert(
            page.id.clone(),
            page_info("schemas/supplement-1.0/page-30h.yaml"),
        );

        let err = validate_presence_by_namespace(root, &[(path, page)], &info)
            .expect_err("page-level present_when on non-SpecFamily namespace must fail");
        for token in [
            "supplement-1.0",
            "SuppGatedPage",
            "schemas/supplement-1.0/page-30h.yaml",
            "not supported",
            "present_when",
        ] {
            assert!(err.contains(token), "missing {token:?} in error: {err}");
        }
    }

    #[test]
    fn spec_family_accepts_valid_page_level_present_when() {
        let lower = parse_page_schema(
            "schema: openxcvr.page.v1\n\
             kind: page\n\
             id: CmisLowerMemory\n\
             title: Lower Memory\n\
             page_address: lower\n\
             fields:\n\
               - { name: flat_mem, offset: 2, bit_offset: 7, bit_width: 1, type: bool }\n",
        )
        .unwrap();
        let upper = parse_page_schema(
            "schema: openxcvr.page.v1\n\
             kind: page\n\
             id: CmisUpperPage\n\
             title: Upper Page\n\
             page_address: 10h\n\
             present_when: \"lower_memory.flat_mem == false\"\n\
             fields:\n\
               - { name: ctrl, offset: 128, type: u8 }\n",
        )
        .unwrap();
        let root = Path::new("schemas");
        let lower_path = PathBuf::from("schemas/cmis/lower-memory.yaml");
        let upper_path = PathBuf::from("schemas/cmis/page-10h.yaml");
        let mut info = BTreeMap::new();
        info.insert(
            lower.id.clone(),
            page_info("schemas/cmis/lower-memory.yaml"),
        );
        info.insert(upper.id.clone(), page_info("schemas/cmis/page-10h.yaml"));

        validate_presence_by_namespace(root, &[(lower_path, lower), (upper_path, upper)], &info)
            .expect("valid SpecFamily page-level present_when must pass");
    }
}
