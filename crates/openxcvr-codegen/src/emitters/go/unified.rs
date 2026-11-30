//! Vocabulary-derived Go result types and strict JSON conversions.
use anyhow::{bail, Context};
use heck::ToPascalCase;
use std::fmt::Write;

use crate::ir::unified::{ControlPlanCall, UnifiedConcept, UnifiedFile, UnifiedModel};

/// Emit the standalone, pure-Go unified surface.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    let mut out = RUNTIME.to_owned();
    out.push_str("var ConceptCodes = map[string]int32{\n");
    for area in &model.areas {
        for concept in &area.concepts {
            codes(&mut out, concept, "")?;
        }
    }
    out.push_str("}\nvar AreaCodes = map[string]int32{\n");
    for area in &model.vocabulary.areas {
        writeln!(
            out,
            "{:?}: {},",
            area.name,
            area.code.context("area code missing")?
        )?;
    }
    let area_calls: Vec<_> = model.area_calls().collect();
    out.push_str("}\nvar AreaCalls = map[string]string{\n");
    for (area, _) in &area_calls {
        writeln!(out, "{:?}: {:?},", area.name, area.call)?;
    }
    out.push_str("}\nvar enumValues = map[string][]string{\n");
    for enumeration in &model.vocabulary.enumerations {
        writeln!(out, "{:?}: {{", enumeration.name)?;
        for value in &enumeration.values {
            writeln!(out, "{:?},", value.name)?;
        }
        out.push_str("},\n");
    }
    out.push_str("}\nvar conceptTypes = map[string]reflect.Type{\n");
    for area in &model.areas {
        for concept in &area.concepts {
            type_entry(&mut out, concept, "", false, false)?;
        }
    }
    out.push_str("}\nvar conceptEnums = map[string]string{\n");
    for area in &model.areas {
        for c in &area.concepts {
            if let Some(e) = &c.enumeration {
                writeln!(out, "{:?}: {e:?},", c.name)?;
            }
            for m in c.members.iter().flatten() {
                if let Some(e) = &m.enumeration {
                    writeln!(out, "{:?}: {e:?},", format!("{}.{}", c.name, m.name))?;
                }
            }
        }
    }
    out.push_str("}\nvar areaTypes = map[reflect.Type]string{\n");
    for area in model.vocabulary.areas.iter().filter(|area| !area.plan_only) {
        writeln!(
            out,
            "reflect.TypeOf({}{{}}): {:?},",
            area.name.to_pascal_case(),
            area.name
        )?;
    }
    out.push_str("}\n");
    for area in &model.areas {
        for c in &area.concepts {
            if let Some(members) = &c.members {
                structure(&mut out, &c.name.to_pascal_case(), members, false)?;
            }
        }
    }
    for area in model.vocabulary.areas.iter().filter(|area| !area.plan_only) {
        let concepts = model
            .areas
            .iter()
            .find(|a| a.area == area.name)
            .map_or(&[][..], |a| a.concepts.as_slice());
        let name = area.name.to_pascal_case();
        structure(&mut out, &name, concepts, true)?;
        if area_calls
            .iter()
            .any(|(callable, _)| callable.name == area.name)
        {
            writeln!(out, "func (x *Xcvr) {}() (*{name}, error) {{\nvar result {name}\nerr := x.call(\"read_{}\", 0, &result)\nreturn &result, err\n}}", area.call.to_pascal_case(), area.call)?;
        }
    }
    for (concept, call) in model.control_plans() {
        let (args, values, documentation) = match call {
            ControlPlanCall::TxDisable => ("lane *uint16, on bool", "lane, on", "plans transmitter disable. A nil lane selects all lanes; otherwise use a one-based lane."),
            ControlPlanCall::LowPower => ("on bool", "nil, on", "plans a software low-power request."),
            ControlPlanCall::Reset => ("", "nil, false", "plans a software reset."),
        };
        let method = call.method().to_pascal_case();
        let code = concept.code.context("control concept code missing")?;
        writeln!(out, "// {method} {documentation}\nfunc (x *Xcvr) {method}({args}) (*ControlPlan, error) {{ return x.planControl({code}, {values}) }}")?;
    }
    Ok(vec![UnifiedFile {
        path: "types_generated.go".into(),
        contents: super::format_go(&out),
    }])
}
fn codes(out: &mut String, c: &UnifiedConcept, prefix: &str) -> anyhow::Result<()> {
    let name = format!("{prefix}{}", c.name);
    writeln!(
        out,
        "{name:?}: {},",
        c.code.context("concept code missing")?
    )?;
    for m in c.members.iter().flatten() {
        codes(out, m, &format!("{name}."))?;
    }
    Ok(())
}
fn ty(c: &UnifiedConcept, member: bool) -> anyhow::Result<String> {
    let mut t = match c.kind.as_str() {
        "text" => "string".into(),
        "count" => "uint64".into(),
        "flag" => "bool".into(),
        "quantity" if c.unit.as_deref() == Some("dBm") => "Dbm".into(),
        "quantity" => "float64".into(),
        "enumeration" => "Enumerated".into(),
        "record" => c.name.to_pascal_case(),
        other => bail!("unknown Go unified kind {other}"),
    };
    if c.list.unwrap_or(false) {
        t = format!("[]{t}");
    }
    if !member && c.cardinality.as_deref() == Some("lane") {
        t = format!("[]Lane[{t}]");
    }
    Ok(t)
}
fn type_entry(
    out: &mut String,
    c: &UnifiedConcept,
    prefix: &str,
    member: bool,
    inherited_lane: bool,
) -> anyhow::Result<()> {
    let name = format!("{prefix}{}", c.name);
    let t = ty(c, member)?;
    let t = if inherited_lane {
        format!("[]Lane[{t}]")
    } else {
        t
    };
    writeln!(out, "{name:?}: reflect.TypeOf((*{t})(nil)).Elem(),")?;
    for m in c.members.iter().flatten() {
        type_entry(
            out,
            m,
            &format!("{name}."),
            true,
            c.cardinality.as_deref() == Some("lane"),
        )?;
    }
    Ok(())
}
fn structure(
    out: &mut String,
    name: &str,
    concepts: &[UnifiedConcept],
    area: bool,
) -> anyhow::Result<()> {
    writeln!(out, "type {name} struct {{")?;
    if area {
        out.push_str("Standard Standard `json:\"standard\"`\n");
    }
    for c in concepts {
        let t = ty(c, !area)?;
        let t = if t.starts_with("[]") {
            t
        } else {
            format!("*{t}")
        };
        writeln!(
            out,
            "{} {t} `json:\"{},omitempty\" enum:\"{}\"`",
            c.name.to_pascal_case(),
            c.name,
            c.enumeration.as_deref().unwrap_or("")
        )?;
    }
    out.push_str("}\n");
    Ok(())
}

const RUNTIME: &str = r###"// Code generated by openxcvr-codegen from the unified vocabulary. DO NOT EDIT.
package unified

import (
    "bytes"
    "encoding/json"
    "fmt"
    "io"
    "math"
    "reflect"
    "strconv"
    "strings"
    "unicode/utf8"
)

// Optional scalars/records use pointers. Lists and lanes use nil for absent,
// and a non-nil zero-length slice for present-empty. Counts cross JSON as
// binary64 numbers; only exactly representable uint64 values are encodable.
type Standard struct {
    Family string `json:"family"`
    ReportedRevision uint8 `json:"reported_revision"`
    DecodedRevision string `json:"decoded_revision"`
    Assumed bool `json:"assumed"`
}
type Dbm struct { Dbm *float64; NoPower bool }
type Enumerated struct {
    Name string `json:"name"`
    Unified *string `json:"unified"`
}
type Lane[T any] struct {
    Lane uint16 `json:"lane"`
    Value T `json:"value"`
}
type Capability struct {
    Concept string `json:"concept"`
    Supported bool `json:"supported"`
    Reason *string `json:"reason,omitempty"`
}
type Capabilities struct {
    Capabilities []Capability `json:"capabilities"`
    Standard Standard `json:"standard"`
}
type Value struct {
    Concept string `json:"concept"`
    Standard Standard `json:"standard"`
    Value any `json:"value"`
}

// decodeJSON uses literal numbers and exact, case-sensitive field lookup.
// It rejects duplicate keys, null outside the one nullable field, and invalid
// UTF-8 (including unpaired escaped surrogates) instead of replacing bytes.
func decodeJSON(data []byte, out any) error {
    if !utf8.Valid(data) { return fmt.Errorf("invalid UTF-8") }
    if err := checkSurrogates(data); err != nil { return err }
    d := json.NewDecoder(bytes.NewReader(data)); d.UseNumber()
    obj, err := jsonNode(d)
    if err != nil { return err }
    if _, err = d.Token(); err != io.EOF { return fmt.Errorf("trailing JSON") }
    dst := reflect.ValueOf(out).Elem()
    value := reflect.New(dst.Type()).Elem()
    if err := decodeNode(obj, value, ""); err != nil { return err }
    dst.Set(value)
    return nil
}
func checkSurrogates(data []byte) error {
    for i:=0; i<len(data); i++ {
        if data[i]!='\\' { continue }; i++
        if i>=len(data) || data[i]!='u' { continue }
        if i+4>=len(data) { return fmt.Errorf("invalid escape") }
        n,err:=strconv.ParseUint(string(data[i+1:i+5]),16,16); if err!=nil { return err }; i+=4
        if n>=0xdc00 && n<=0xdfff { return fmt.Errorf("unpaired surrogate") }
        if n>=0xd800 && n<=0xdbff {
            if i+6>=len(data) || string(data[i+1:i+3])!="\\u" { return fmt.Errorf("unpaired surrogate") }
            m,err:=strconv.ParseUint(string(data[i+3:i+7]),16,16)
            if err!=nil || m<0xdc00 || m>0xdfff { return fmt.Errorf("unpaired surrogate") }; i+=6
        }
    }; return nil
}
func jsonNode(d *json.Decoder) (any,error) {
    t,err:=d.Token(); if err!=nil { return nil,err }
    switch t {
    case json.Delim('{'):
        m:=map[string]any{}
        for d.More() { k,e:=d.Token(); if e!=nil{return nil,e}; key,ok:=k.(string); if !ok{return nil,fmt.Errorf("object key")}; if _,ok=m[key];ok{return nil,fmt.Errorf("duplicate member %s",key)}; v,e:=jsonNode(d);if e!=nil{return nil,e};m[key]=v }
        _,err=d.Token();return m,err
    case json.Delim('['):
        a:=[]any{};for d.More(){v,e:=jsonNode(d);if e!=nil{return nil,e};a=append(a,v)};_,err=d.Token();return a,err
    };return t,nil
}
func decodeNode(obj any, dst reflect.Value, enumeration string) error {
    if obj==nil { return fmt.Errorf("unexpected null") }
    if dst.Kind()==reflect.Pointer { dst.Set(reflect.New(dst.Type().Elem()));return decodeNode(obj,dst.Elem(),enumeration) }
    if leaf,ok:=dst.Addr().Interface().(interface{decodeUnifiedLeaf(any) error});ok {return leaf.decodeUnifiedLeaf(obj)}
    bad:=func()error{return fmt.Errorf("invalid %s",dst.Type())}
    switch dst.Kind() {
    case reflect.String: v,ok:=obj.(string);if !ok{return bad()};dst.SetString(v)
    case reflect.Bool: v,ok:=obj.(bool);if !ok{return bad()};dst.SetBool(v)
    case reflect.Uint8,reflect.Uint16,reflect.Uint64:
        n,ok:=obj.(json.Number);if !ok{return bad()}
        s:=string(n);u,e:=strconv.ParseUint(s,10,dst.Type().Bits())
        if e!=nil{return bad()}
        if dst.Kind()==reflect.Uint64 && u>1<<53 {
            f,e:=strconv.ParseFloat(s,64);if e!=nil || f>=math.Exp2(64) || number(f)!=s {return bad()};u=uint64(f)
        };dst.SetUint(u)
    case reflect.Float64:
        n,ok:=obj.(json.Number);if !ok{return bad()};f,e:=strconv.ParseFloat(string(n),64);if e!=nil || math.IsInf(f,0) || math.IsNaN(f){return bad()};dst.SetFloat(f)
    case reflect.Slice:
        a,ok:=obj.([]any);if !ok{return bad()};dst.Set(reflect.MakeSlice(dst.Type(),len(a),len(a)));for i,v:=range a{if e:=decodeNode(v,dst.Index(i),enumeration);e!=nil{return e}}
    case reflect.Struct:
        m,ok:=obj.(map[string]any);if !ok{return bad()}
        if dst.Type()==reflect.TypeOf(Dbm{}) {
            if len(m)!=1{return bad()};if v,ok:=m["no_power"];ok {if v!=true{return bad()};dst.FieldByName("NoPower").SetBool(true);return nil}
            v,ok:=m["dbm"];if !ok{return bad()};return decodeNode(v,dst.FieldByName("Dbm"),"")
        }
        // Carry the concept's enumeration constraint through a lane wrapper,
        // including lanes whose values are themselves lists.
        if strings.HasPrefix(dst.Type().Name(), "Lane[") {
            if len(m)!=2{return bad()}
            if e:=decodeNode(m["lane"],dst.FieldByName("Lane"),"");e!=nil{return e}
            return decodeNode(m["value"],dst.FieldByName("Value"),enumeration)
        }
        if area,ok:=areaTypes[dst.Type()];ok {
            if len(m)!=3 || m["area"]!=area{return bad()}
            if e:=decodeNode(m["standard"],dst.FieldByName("Standard"),"");e!=nil{return e}
            values,ok:=m["values"].(map[string]any);if !ok{return bad()};return decodeFields(values,dst,true)
        }
        if dst.Type()==reflect.TypeOf(Value{}) {
            if len(m)!=3{return bad()};c,ok:=m["concept"].(string);if !ok{return bad()};t,ok:=conceptTypes[c];if !ok{return bad()}
            dst.FieldByName("Concept").SetString(c)
            if e:=decodeNode(m["standard"],dst.FieldByName("Standard"),"");e!=nil{return e}
            v:=reflect.New(t).Elem();if e:=decodeNode(m["value"],v,conceptEnums[c]);e!=nil{return e};dst.FieldByName("Value").Set(v);return nil
        }
        if e:=decodeFields(m,dst,false);e!=nil{return e}
        if dst.Type()==reflect.TypeOf(Enumerated{}) && enumeration!="" {
            v:=dst.FieldByName("Unified");if !v.IsNil(){found:=false;for _,s:=range enumValues[enumeration]{if s==v.Elem().String(){found=true}};if !found{return bad()}}
        }
        if dst.Type()==reflect.TypeOf(Capability{}) {
            if _,ok:=ConceptCodes[dst.FieldByName("Concept").String()];!ok{return bad()}
            if dst.FieldByName("Supported").Bool()!=dst.FieldByName("Reason").IsNil(){return bad()}
        }
    default: return bad()
    };return nil
}
func decodeFields(m map[string]any,dst reflect.Value,area bool) error {
    known:=map[string]bool{}
    for i:=0;i<dst.NumField();i++ {
        f:=dst.Type().Field(i);if f.PkgPath!="" || (area && f.Name=="Standard"){continue}
        tag:=strings.Split(f.Tag.Get("json"),",");name:=tag[0];known[name]=true
        obj,ok:=m[name];if !ok{if len(tag)>1{continue};return fmt.Errorf("missing member %s",name)}
        if obj==nil && ((dst.Type()==reflect.TypeOf(Enumerated{}) && name=="unified") || f.Tag.Get("nullable")=="true"){continue}
        if e:=decodeNode(obj,dst.Field(i),f.Tag.Get("enum"));e!=nil{return fmt.Errorf("%s: %w",name,e)}
    }
    for k:=range m{if !known[k]{return fmt.Errorf("unknown member %s",k)}};return nil
}

// plainResult is the generated inverse of the strict shape decoder.
func plainResult(v reflect.Value) (any,error) {
    if !v.IsValid() { return nil,nil }
    if v.Kind()==reflect.Interface || v.Kind()==reflect.Pointer {
        if v.IsNil(){return nil,nil};return plainResult(v.Elem())
    }
    if leaf,ok:=v.Interface().(interface{plainUnifiedLeaf() (any,error)});ok {return leaf.plainUnifiedLeaf()}
    if v.Kind()==reflect.Struct {
        if v.Type()==reflect.TypeOf(Dbm{}) {
            if v.FieldByName("NoPower").Bool(){return map[string]any{"no_power":true},nil}
            if v.FieldByName("Dbm").IsNil(){return nil,fmt.Errorf("missing dbm")};p,e:=plainResult(v.FieldByName("Dbm"));return map[string]any{"dbm":p},e
        }
        m:=map[string]any{}
        area,isArea:=areaTypes[v.Type()]
        for i:=0;i<v.NumField();i++ {
            f:=v.Type().Field(i);if f.PkgPath!=""{continue};tag:=strings.Split(f.Tag.Get("json"),",");value:=v.Field(i)
            if isArea && f.Name=="Standard" {continue}
            if len(tag)>1 && (value.Kind()==reflect.Pointer || value.Kind()==reflect.Slice) && value.IsNil(){continue}
            p,e:=plainResult(value);if e!=nil{return nil,e};m[tag[0]]=p
        }
        if isArea {s,e:=plainResult(v.FieldByName("Standard"));return map[string]any{"area":area,"standard":s,"values":m},e};return m,nil
    }
    if v.Kind()==reflect.Slice || v.Kind()==reflect.Array {
        a:=make([]any,v.Len());for i:=range a{p,e:=plainResult(v.Index(i));if e!=nil{return nil,e};a[i]=p};return a,nil
    }
    return v.Interface(),nil
}

"###;
