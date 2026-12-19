//! Business-agnostic, resource-bounded JSON and XML parsing primitives for Lua plugins.

use mlua::{Lua, Table, Value as LuaValue};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::Value as JsonValue;

use crate::storage::json_to_lua;

pub const MAX_PARSE_INPUT_BYTES: usize = 256 * 1024;
pub const MAX_JSON_DEPTH: usize = 16;
pub const MAX_XML_NODES: u32 = 4096;
pub const MAX_XML_DEPTH: usize = 24;

pub fn install_lua_parse(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set(
        "json",
        lua.create_function(|lua, text: String| match parse_json_to_lua(lua, &text) {
            Ok(value) => Ok((value, LuaValue::Nil)),
            Err(err) => Ok((
                LuaValue::Nil,
                LuaValue::String(lua.create_string(err.to_string())?),
            )),
        })?,
    )?;
    table.set(
        "xml",
        lua.create_function(|lua, text: String| match parse_xml_to_lua(lua, &text) {
            Ok(value) => Ok((value, LuaValue::Nil)),
            Err(err) => Ok((
                LuaValue::Nil,
                LuaValue::String(lua.create_string(err.to_string())?),
            )),
        })?,
    )?;
    Ok(table)
}

pub fn parse_json_to_lua(lua: &Lua, text: &str) -> mlua::Result<LuaValue> {
    if text.len() > MAX_PARSE_INPUT_BYTES {
        return Err(mlua::Error::runtime(format!(
            "JSON input exceeds {MAX_PARSE_INPUT_BYTES} byte limit"
        )));
    }
    let parsed: JsonValue = serde_json::from_str(text)
        .map_err(|err| mlua::Error::runtime(format!("invalid JSON: {err}")))?;
    validate_json_depth(&parsed, 0)?;
    json_to_lua(lua, &parsed)
}

fn validate_json_depth(value: &JsonValue, depth: usize) -> mlua::Result<()> {
    if depth > MAX_JSON_DEPTH {
        return Err(mlua::Error::runtime(format!(
            "JSON nesting exceeds {MAX_JSON_DEPTH} levels"
        )));
    }
    match value {
        JsonValue::Array(items) => {
            for item in items {
                validate_json_depth(item, depth + 1)?;
            }
        }
        JsonValue::Object(map) => {
            for item in map.values() {
                validate_json_depth(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn parse_xml_to_lua(lua: &Lua, text: &str) -> mlua::Result<LuaValue> {
    if text.len() > MAX_PARSE_INPUT_BYTES {
        return Err(mlua::Error::runtime(format!(
            "XML input exceeds {MAX_PARSE_INPUT_BYTES} byte limit"
        )));
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_XML_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, options)
        .map_err(|err| mlua::Error::runtime(format!("invalid XML: {err}")))?;
    let root = xml_node_to_lua(lua, doc.root_element(), 0)?;
    Ok(LuaValue::Table(root))
}

fn xml_node_to_lua(lua: &Lua, node: Node<'_, '_>, depth: usize) -> mlua::Result<Table> {
    if depth > MAX_XML_DEPTH {
        return Err(mlua::Error::runtime(format!(
            "XML nesting exceeds {MAX_XML_DEPTH} levels"
        )));
    }
    let out = lua.create_table()?;
    out.set("tag", node.tag_name().name())?;

    let attrs = lua.create_table()?;
    for attr in node.attributes() {
        attrs.set(attr.name(), attr.value())?;
    }
    out.set("attrs", attrs)?;

    let mut direct_text = String::new();
    let children = lua.create_table()?;
    let mut child_idx = 0usize;
    for child in node.children() {
        if child.is_text() {
            if let Some(fragment) = child.text() {
                direct_text.push_str(fragment);
            }
        } else if child.is_element() {
            child_idx += 1;
            children.set(child_idx, xml_node_to_lua(lua, child, depth + 1)?)?;
        }
    }
    let trimmed = direct_text.trim();
    if !trimmed.is_empty() {
        out.set("text", trimmed)?;
    }
    out.set("children", children)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_enforces_size_and_depth_limits() {
        let lua = Lua::new();
        let parse = install_lua_parse(&lua).unwrap();
        lua.globals().set("parse", parse).unwrap();

        let title: String = lua
            .load(r#"local v = parse.json('{"DisplayName":"Hades","AppName":"hades-1"}'); return v.DisplayName"#)
            .eval()
            .unwrap();
        assert_eq!(title, "Hades");

        let (bad_val, bad_err): (LuaValue, String) = lua
            .load(r#"return parse.json('{bad json')"#)
            .eval()
            .unwrap();
        assert!(matches!(bad_val, LuaValue::Nil));
        assert!(bad_err.contains("invalid JSON"));

        let deep = "[".repeat(MAX_JSON_DEPTH + 2) + &"]".repeat(MAX_JSON_DEPTH + 2);
        assert!(parse_json_to_lua(&lua, &deep).is_err());

        let huge = format!("\"{}\"", "a".repeat(MAX_PARSE_INPUT_BYTES));
        assert!(parse_json_to_lua(&lua, &huge).is_err());
    }

    #[test]
    fn parses_xml_and_rejects_dtd_and_excessive_depth() {
        let lua = Lua::new();
        let parse = install_lua_parse(&lua).unwrap();
        lua.globals().set("parse", parse).unwrap();

        let xml = r#"<DiPManifest><gameTitles><gameTitle locale="en_US">Apex Legends</gameTitle></gameTitles></DiPManifest>"#;
        lua.globals().set("sample_xml", xml).unwrap();
        let (tag, locale, title): (String, String, String) = lua
            .load(
                r#"
                local doc = parse.xml(sample_xml)
                local gt = doc.children[1].children[1]
                return doc.tag, gt.attrs.locale, gt.text
            "#,
            )
            .eval()
            .unwrap();
        assert_eq!(tag, "DiPManifest");
        assert_eq!(locale, "en_US");
        assert_eq!(title, "Apex Legends");

        let (bad_xml, bad_xml_err): (LuaValue, String) = lua
            .load(r#"return parse.xml('<unclosed>')"#)
            .eval()
            .unwrap();
        assert!(matches!(bad_xml, LuaValue::Nil));
        assert!(bad_xml_err.contains("invalid XML"));

        let dtd = r#"<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>"#;
        assert!(parse_xml_to_lua(&lua, dtd).is_err());

        let deep_xml = "<a>".repeat(MAX_XML_DEPTH + 2) + &"</a>".repeat(MAX_XML_DEPTH + 2);
        assert!(parse_xml_to_lua(&lua, &deep_xml).is_err());
    }
}
