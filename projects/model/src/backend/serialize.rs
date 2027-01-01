#![expect(
    clippy::disallowed_types,
    reason = "provider message arrays embed free-form tool inputs and schemas"
)]
use crate::types::Message;
use contract::ToolDef;
use serde_json::{Value, json};

#[must_use]
pub fn openai_messages(messages: &[Message], system: &str) -> Value {
    let mut out = vec![];

    if !system.is_empty() {
        out.push(json!({ "role": "system", "content": system }));
    }

    for msg in messages {
        match msg {
            Message::User { content } => {
                out.push(json!({ "role": "user", "content": content }));
            }
            Message::Assistant { text, tool_calls } => {
                if tool_calls.is_empty() {
                    out.push(json!({
                        "role": "assistant",
                        "content": text.as_deref().unwrap_or(""),
                    }));
                } else {
                    let tc_list: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": serde_json::to_string(&tc.input)
                                        .unwrap_or_default(),
                                },
                            })
                        })
                        .collect();
                    let content: Option<&str> = text.as_deref().filter(|t| !t.is_empty());
                    out.push(json!({
                        "role": "assistant",
                        "content": content,
                        "tool_calls": tc_list,
                    }));
                }
            }
            Message::ToolResults(results) => {
                for r in results {
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": r.tool_use_id,
                        "content": r.content,
                    }));
                }
            }
        }
    }

    Value::Array(out)
}

#[must_use]
pub fn openai_tools(tools: &[ToolDef]) -> Value {
    tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Message;
    use contract::{ToolCall, ToolResult};

    fn user(s: &str) -> Message {
        Message::User {
            content: s.to_owned(),
        }
    }
    fn assistant(text: &str) -> Message {
        Message::Assistant {
            text: Some(text.to_owned()),
            tool_calls: vec![],
        }
    }
    fn assistant_with_tool(text: Option<&str>, id: &str, name: &str) -> Message {
        Message::Assistant {
            text: text.map(str::to_owned),
            tool_calls: vec![ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                input: json!({ "arg": "val" }),
            }],
        }
    }
    fn tool_result(id: &str, content: &str, is_error: bool) -> Message {
        Message::ToolResults(vec![ToolResult {
            tool_use_id: id.to_owned(),
            content: content.to_owned(),
            is_error,
        }])
    }

    #[test]
    fn openai_empty_no_system() {
        let v = openai_messages(&[], "");
        assert_eq!(v, json!([]));
    }

    #[test]
    fn openai_system_injected_first() {
        let v = openai_messages(&[user("hi")], "you are helpful");
        assert_eq!(v[0]["role"], "system");
        assert_eq!(v[0]["content"], "you are helpful");
        assert_eq!(v[1]["role"], "user");
    }

    #[test]
    fn openai_assistant_no_tools_has_content() {
        let v = openai_messages(&[assistant("hello")], "");
        assert_eq!(v[0]["role"], "assistant");
        assert_eq!(v[0]["content"], "hello");
    }

    #[test]
    fn openai_assistant_with_tools_content_is_null() {
        let v = openai_messages(&[assistant_with_tool(None, "tc1", "bash")], "");
        assert!(
            v[0]["content"].is_null(),
            "content should be null with tool_calls, got: {:?}",
            v[0]["content"]
        );
        assert!(v[0]["tool_calls"].is_array());
    }

    #[test]
    fn openai_tool_call_arguments_serialized_as_string() {
        let v = openai_messages(&[assistant_with_tool(None, "tc1", "bash")], "");
        let args = v[0]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .unwrap();
        let parsed: Value = serde_json::from_str(args).unwrap();
        assert_eq!(parsed["arg"], "val");
    }

    #[test]
    fn openai_tool_results_use_tool_role() {
        let v = openai_messages(&[tool_result("tc1", "done", false)], "");
        assert_eq!(v[0]["role"], "tool");
        assert_eq!(v[0]["tool_call_id"], "tc1");
        assert_eq!(v[0]["content"], "done");
    }

    #[test]
    fn openai_multiple_tool_results_each_get_own_message() {
        let msg = Message::ToolResults(vec![
            ToolResult {
                tool_use_id: "t1".into(),
                content: "a".into(),
                is_error: false,
            },
            ToolResult {
                tool_use_id: "t2".into(),
                content: "b".into(),
                is_error: false,
            },
        ]);
        let v = openai_messages(&[msg], "");
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[0]["tool_call_id"], "t1");
        assert_eq!(v[1]["tool_call_id"], "t2");
    }

    #[test]
    fn openai_user_message_no_system_no_prefix() {
        let v = openai_messages(&[user("test")], "");
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["role"], "user");
    }

    fn make_tool(name: &str) -> ToolDef {
        ToolDef {
            name: name.to_owned(),
            description: "does stuff".to_owned(),
            input_schema: json!({ "type": "object", "properties": {}, "required": [] }),
        }
    }

    #[test]
    fn openai_tools_empty_list() {
        let v = openai_tools(&[]);
        assert_eq!(v, json!([]));
    }

    #[test]
    fn openai_tools_shape() {
        let v = openai_tools(&[make_tool("bash")]);
        assert_eq!(v[0]["type"], "function");
        assert_eq!(v[0]["function"]["name"], "bash");
        assert_eq!(v[0]["function"]["description"], "does stuff");
        assert!(v[0]["function"]["parameters"].is_object());
    }

    #[test]
    fn openai_tools_multiple() {
        let tools = vec![make_tool("read_file"), make_tool("write_file")];
        let v = openai_tools(&tools);
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[0]["function"]["name"], "read_file");
        assert_eq!(v[1]["function"]["name"], "write_file");
    }
}
