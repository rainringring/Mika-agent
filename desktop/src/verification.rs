//! 从本轮成功工具事件提取证据，核对文件交付和来源链接，并生成可显示的核验结果。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::LazyLock,
};

use mika::{
    agent::event::{ContentItem, Event, ToolResultStatus},
    application::{
        Workspace,
        file_intent::{chat_only, explicitly_chat_only, marked_prose_lines, prose_lines},
    },
};
use regex::Regex;
use url::Url;

use crate::storage::Conversation;

static FILE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\w./\\-]+\.(?:html?|css|js|ts|py|rs|cpp|c|cc|h|hpp|md|txt|csv|tsv|json|ya?ml|toml|xml|svg|docx|xlsx|pptx|pdf|zip|png|jpe?g|gif|webp|mp4|webm)\b").unwrap()
});
static FILE_RENAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?P<explicit>改名(?:为|成)|重命名为|更名为|改(?:为|成)\s*(?:保存为|保存到|写入|写到|输出到))|改为|改成|换成|\bto\b").unwrap()
});
static WEB_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https?://[^\s<>"\x60\[\]）。，、；！？]+"#).unwrap());

pub(crate) fn writes_artifact(name: &str) -> bool {
    matches!(name, "write_file" | "export_sandbox_file")
}

pub(crate) fn successful_writes<'a>(
    items: impl IntoIterator<Item = &'a ContentItem>,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut calls = HashMap::new();
    items.into_iter().filter_map(move |item| match item {
        ContentItem::ToolCall(call) if writes_artifact(&call.name) => {
            if let Some(path) = call.arguments["file_path"].as_str() {
                calls.insert(call.tool_call_id.as_str(), (call.name.as_str(), path));
            }
            None
        }
        ContentItem::ToolResult {
            tool_call_id,
            name,
            status,
            ..
        } if writes_artifact(name) => {
            let (called_tool, path) = calls.remove(tool_call_id.as_str())?;
            (called_tool == name && *status == ToolResultStatus::Success)
                .then_some((tool_call_id.as_str(), path))
        }
        _ => None,
    })
}

fn file_rename(clause: &str) -> Option<(Option<&str>, &str)> {
    let lower = clause.to_ascii_lowercase();
    for change in FILE_RENAME.captures_iter(clause) {
        let marker = change.get(0)?;
        let prefix = &lower[..marker.start()];
        let mut sources = FILE_NAME.find_iter(&clause[..marker.start()]);
        let source = sources.next();
        if sources.next().is_some() {
            continue;
        }
        let identifies_file = [
            "文件名",
            "文件名称",
            "交付文件",
            "输出文件",
            "保存路径",
            "输出路径",
            "交付路径",
            "file name",
            "filename",
            "output file",
            "rename ",
        ]
        .iter()
        .any(|term| prefix.contains(term));
        let source_at_end = source.is_some_and(|name| {
            prefix[name.end()..]
                .trim_matches(|ch: char| {
                    ch.is_whitespace() || matches!(ch, '`' | '"' | '\'' | '”' | '」' | '』')
                })
                .is_empty()
        });
        let applies = if marker.as_str().eq_ignore_ascii_case("to") {
            identifies_file && (prefix.contains("rename ") || prefix.contains("change "))
        } else {
            change.name("explicit").is_some() || identifies_file || source_at_end
        };
        if !applies || (prefix.contains("沙箱") && !prefix.contains("工作区")) {
            continue;
        }
        let rest = clause[marker.end()..].trim_start_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '`' | '"' | '\'' | '“' | '「' | '『')
        });
        if let Some(target) = FILE_NAME.find(rest)
            && target.start() == 0
            && !target.as_str().starts_with("/workspace/")
        {
            return Some((source.map(|name| name.as_str()), target.as_str()));
        }
    }
    None
}

fn missing_files<'a>(
    requests: impl IntoIterator<Item = &'a str>,
    verified: &[String],
) -> Vec<String> {
    let accepted: BTreeSet<_> = verified.iter().map(|path| path_key(path)).collect();
    let mut expected = BTreeMap::new();
    let clauses = requests
        .into_iter()
        .filter(|request| !chat_only(request))
        .flat_map(prose_lines)
        .flat_map(|line| line.split(['，', '。', '；', ';']));
    // 依照消息顺序更新交付目标。未点明原文件时，只有一个待交付路径才能确定替换对象。
    for clause in clauses {
        if let Some((source, target)) = file_rename(clause) {
            if let Some(source) = source {
                let key = path_key(source);
                // 优先匹配完整文件名，再尝试去掉紧贴路径的中文介词。
                if expected.remove(&key).is_none()
                    && let Some(path) = [
                        "请帮我把",
                        "请帮我将",
                        "帮我把",
                        "帮我将",
                        "请把",
                        "请将",
                        "把",
                        "将",
                    ]
                    .iter()
                    .find_map(|prefix| key.strip_prefix(prefix))
                {
                    expected.remove(path);
                }
            } else if expected.len() == 1 {
                expected.clear();
            }
            expected.insert(path_key(target), target.to_owned());
            continue;
        }
        let lower = clause.to_ascii_lowercase();
        let destination = [
            "保存为",
            "保存到",
            "写入",
            "写到",
            "生成",
            "新建",
            "创建",
            "产出",
            "交付",
            "修改",
            "更新",
            "覆盖",
            "save as",
            "save to",
            "create ",
            "generate ",
            "write ",
        ]
        .into_iter()
        .filter_map(|verb| lower.find(verb).map(|index| index + verb.len()))
        .min();
        if let Some(destination) = destination {
            let end = ["并读取", "然后读取", "并参考", "and read ", "using "]
                .into_iter()
                .filter_map(|verb| lower[destination..].find(verb))
                .min()
                .map_or(clause.len(), |end| destination + end);
            let segment = &clause[destination..end];
            for name in FILE_NAME.find_iter(segment) {
                let prefix = &segment[..name.start()];
                let explicitly_sandbox = prefix.rfind("沙箱").is_some_and(|sandbox| {
                    prefix
                        .rfind("工作区")
                        .is_none_or(|workspace| sandbox > workspace)
                }) || name.as_str().starts_with("/workspace/");
                if !explicitly_sandbox {
                    expected.insert(path_key(name.as_str()), name.as_str().to_owned());
                }
            }
        }
    }
    expected
        .into_iter()
        .filter_map(|(key, path)| (!accepted.contains(&key)).then_some(path))
        .take(12)
        .collect()
}

fn path_key(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase()
}

pub(crate) fn requests_artifact(request: &str) -> bool {
    if chat_only(request) {
        return false;
    }
    prose_lines(request)
        .flat_map(|line| line.split(['，', '。', '；', ';']))
        .any(|clause| {
            let clause = clause.to_ascii_lowercase();
            if ["如何", "怎么", "how to"]
                .iter()
                .any(|phrase| clause.contains(phrase))
            {
                return false;
            }
            ["保存为", "保存到", "另存为", "落盘", "save as", "save to"]
                .iter()
                .any(|phrase| clause.contains(phrase))
                || ([
                    "做", "制作", "创建", "生成", "产出", "交付", "写入", "写到", "create",
                    "generate", "build",
                ]
                .iter()
                .any(|verb| clause.contains(verb))
                    && [
                        "文件",
                        "工作区",
                        "网页",
                        "产物",
                        "file",
                        "website",
                        "图片",
                        "图像",
                        "视频",
                        "动画",
                    ]
                    .iter()
                    .any(|noun| clause.contains(noun)))
        })
}

fn source_link(value: &str) -> Option<String> {
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url.to_string())
}

fn tool_sources(name: &str, content: &str) -> Vec<String> {
    let field = match name {
        "web_search" => "results",
        "github_stars" => "repos",
        "wiki_summary" => {
            return content
                .lines()
                .filter_map(|line| line.strip_prefix("Source: "))
                .filter_map(source_link)
                .collect();
        }
        _ => return Vec::new(),
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    value[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["url"].as_str().and_then(source_link))
        .collect()
}

pub(crate) fn verify_sources(conversation: &mut Conversation) {
    let Some(answer) = conversation.output.as_ref() else {
        return;
    };
    let items: Vec<_> = current_turn_items(&conversation.session.events).collect();
    let web_tool = |name: &str| matches!(name, "web_search" | "github_stars" | "wiki_summary");
    let called = items
        .iter()
        .any(|item| matches!(item, ContentItem::ToolCall(call) if web_tool(&call.name)));
    let explicit = [
        "联网查",
        "网上查",
        "上网查",
        "联网搜索",
        "搜索网上",
        "请查官网",
        "search the web",
        "look up online",
    ]
    .iter()
    .any(|phrase| user_requests(&items).any(|request| request.to_lowercase().contains(phrase)));
    if !called && !explicit {
        return;
    }
    let sources: BTreeSet<_> = items
        .iter()
        .filter_map(|item| match item {
            ContentItem::ToolResult {
                name,
                status: ToolResultStatus::Success,
                content,
                ..
            } if web_tool(name) => Some(tool_sources(name, content)),
            _ => None,
        })
        .flatten()
        .collect();
    let mut rejected = false;
    let answer = WEB_LINK.replace_all(answer, |matched: &regex::Captures<'_>| {
        let raw = matched.get(0).unwrap().as_str();
        let mut end = raw.trim_end_matches(['.', ',', ';', '!', '?']).len();
        while raw[..end].ends_with(')')
            && raw[..end].matches(')').count() > raw[..end].matches('(').count()
        {
            end -= 1;
        }
        let (link, suffix) = raw.split_at(end);
        if source_link(link).is_some_and(|link| sources.contains(&link)) {
            return raw.to_owned();
        }
        rejected = true;
        format!("〔未核验链接〕{suffix}")
    });
    if rejected {
        replace_output(conversation, Some(answer.into_owned()));
        conversation.source_warning = Some("已标记回复中未出现在本轮联网工具结果里的链接。".into());
    } else if sources.is_empty() {
        conversation.source_warning = Some("本轮没有取得可核验的联网来源。".into());
    } else if explicit && !WEB_LINK.is_match(&answer) {
        conversation.source_warning =
            Some("联网工具已返回来源，回复没有附上可核对的原文链接。".into());
    }
}

// 追加要求与原始消息属于同一轮，核验也要包含追加要求前已经完成的工具记录。
fn current_turn_items(events: &[Event]) -> impl Iterator<Item = &ContentItem> {
    events
        .iter()
        .rposition(|event| event.author == "user" && !event.supplemental)
        .into_iter()
        .flat_map(|start| &events[start..])
        .flat_map(|event| &event.content)
}

fn user_requests<'a>(items: &[&'a ContentItem]) -> impl Iterator<Item = &'a str> {
    items.iter().filter_map(|item| match item {
        ContentItem::Message { role, content } if role == "user" => Some(content.as_str()),
        _ => None,
    })
}

fn replace_output(conversation: &mut Conversation, output: Option<String>) {
    if let Some(event) = conversation.session.events.last_mut()
        && let Some(ContentItem::Message { role, content }) = event.content.last_mut()
        && role == "assistant"
        && Some(content.as_str()) == conversation.output.as_deref()
    {
        if let Some(new) = &output {
            content.clone_from(new);
        } else {
            event.content.pop();
            if event.content.is_empty() {
                conversation.session.events.pop();
            }
        }
    }
    conversation.output = output;
}

fn claims_write(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    [
        "已写入",
        "已保存到",
        "已保存为",
        "文件已生成",
        "已生成文件",
        "已创建文件",
        "saved to",
        "written to",
    ]
    .iter()
    .any(|phrase| line.contains(phrase))
}

fn only_verified_claims(answer: &str, verified: &[String]) -> Option<String> {
    let verified: BTreeSet<_> = verified.iter().map(|path| path_key(path)).collect();
    let retained = marked_prose_lines(answer)
        .filter_map(|(line, prose)| {
            if !prose || !claims_write(line) {
                return Some(line);
            }
            let mut files = FILE_NAME.find_iter(line).peekable();
            (files.peek().is_some()
                && files.all(|file| verified.contains(&path_key(file.as_str()))))
            .then_some(line)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let retained = retained.trim();
    (!retained.is_empty()).then(|| retained.to_owned())
}

// 核对用户本轮请求、成功的工具回执以及工作区里当前实际存在的文件。
pub(crate) fn verify_deliverable(scope: Option<&Workspace>, conversation: &mut Conversation) {
    let writes: Vec<_> = current_turn_items(&conversation.session.events).collect();
    if writes.is_empty() {
        return;
    }
    let claims_write = conversation
        .output
        .as_deref()
        .is_some_and(|output| prose_lines(output).any(claims_write));

    if let Some(scope) = scope {
        for (_, path) in successful_writes(writes.iter().copied()) {
            if scope.has_output_file(path)
                && !conversation.verified_files.iter().any(|file| file == path)
            {
                conversation.verified_files.push(path.to_owned());
            }
        }
    }
    let chat_only = user_requests(&writes)
        .last()
        .is_some_and(explicitly_chat_only);
    let missing: Vec<_> = if chat_only {
        Vec::new()
    } else {
        missing_files(user_requests(&writes), &conversation.verified_files)
    };
    let requests_file = !chat_only && user_requests(&writes).any(requests_artifact);
    if missing.is_empty() && !claims_write && !requests_file {
        return;
    }
    if conversation.verified_files.is_empty() || !missing.is_empty() {
        let attempted = writes.iter().any(|item| {
            matches!(item,
                ContentItem::ToolCall(call) if writes_artifact(&call.name)
            )
        });
        if !attempted
            && writes.iter().any(|item| {
                matches!(
                    item,
                    ContentItem::ToolResult {name, status: ToolResultStatus::Success, ..}
                        if name == "execute_host_powershell"
                )
            })
        {
            conversation.verification_warning = Some(
                "本机 PowerShell 工具已执行。外部文件请按命令结果核对，应用只自动核验通过工作区文件工具交付的产物。".into(),
            );
            return;
        }
        if claims_write && let Some(answer) = conversation.output.as_deref() {
            let output = only_verified_claims(answer, &conversation.verified_files);
            replace_output(conversation, output);
        }
        conversation.verification_warning = Some(if missing.is_empty() {
            "本轮没有核验到已写入工作区的产物。请查看工具记录，或继续要求 Agent 生成文件。".into()
        } else {
            format!(
                "以下文件缺少本轮成功写入和落盘的证据：{}。",
                missing.join("、")
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mika::agent::event::{Event, ToolCall};
    use serde_json::json;

    #[test]
    fn sandbox_intermediate_is_not_a_second_desktop_deliverable() {
        let request = "保存为沙箱里的 nailong.png，然后导出到工作区的 nailong/nailong.png。";
        assert!(missing_files([request], &["nailong/nailong.png".into()]).is_empty());
        assert_eq!(
            missing_files(["保存为 nailong/nailong.png"], &[]),
            ["nailong/nailong.png"]
        );
    }
    #[test]
    fn requested_outputs_include_missing_files_but_not_the_input_csv() {
        let request = "请读取 sales.csv，生成 report.md 和 assets/style.css，并参考 notes.txt。";
        assert_eq!(
            missing_files([request], &["report.md".into()]),
            ["assets/style.css"]
        );
    }

    #[test]
    fn supplement_can_replace_a_named_deliverable_or_add_a_second_one() {
        let original = "请生成工作区文件 old-delivery.txt，内容为 steering QA";
        let rename = "将文件名改为 steer-delivery.txt，其他要求照旧。";
        assert!(missing_files([original, rename], &["steer-delivery.txt".into()]).is_empty());
        assert_eq!(
            missing_files([original, rename], &[]),
            ["steer-delivery.txt"]
        );

        let original = "生成 report.md 和 summary.txt。";
        let rename_one = "把 `report.md` 改为 `docs/report.md`。";
        let add = "另外生成 index.html。";
        assert_eq!(
            missing_files([original, rename_one, add], &["docs/report.md".into()]),
            ["index.html", "summary.txt"]
        );
        assert_eq!(
            missing_files([original, "将文件名改为 new.md。"], &["new.md".into()]),
            ["report.md", "summary.txt"]
        );
        assert!(
            missing_files(
                [original, "把 report.md 里的标题改为 example.txt。"],
                &["report.md".into(), "summary.txt".into()],
            )
            .is_empty()
        );
    }

    #[test]
    fn attached_chinese_rename_prefix_preserves_unrelated_and_literal_paths() {
        let original = "生成 report.md 和 summary.txt。";
        let delivered = ["docs/report.md".into(), "summary.txt".into()];
        for rename in [
            "把report.md改为docs/report.md。",
            "请将report.md改成docs/report.md。",
            "把 report.md 改为 docs/report.md。",
            "把`report.md`改为`docs/report.md`。",
        ] {
            assert!(
                missing_files([original, rename], &delivered).is_empty(),
                "{rename}"
            );
            assert_eq!(
                missing_files([original, rename], &["docs/report.md".into()]),
                ["summary.txt"]
            );
        }
        assert_eq!(
            missing_files(
                [
                    "生成 把report.md 和 report.md。",
                    "将 把report.md 改为 docs/report.md。"
                ],
                &["docs/report.md".into()],
            ),
            ["report.md"]
        );
    }

    #[test]
    fn supplement_keeps_file_evidence_from_earlier_in_the_same_turn() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        std::fs::write(directory.path().join("report.md"), "ready")?;
        let workspace = Workspace::new(directory.path(), &[])?;
        let mut conversation = Conversation::default();
        conversation.session.events.extend([
            Event::new(
                "test",
                "user",
                vec![ContentItem::Message {
                    role: "user".into(),
                    content: "生成工作区文件 report.md。".into(),
                }],
            ),
            Event::new(
                "test",
                "coder",
                vec![ContentItem::ToolCall(ToolCall {
                    tool_call_id: "write".into(),
                    name: "write_file".into(),
                    arguments: json!({"file_path": "report.md"}),
                })],
            ),
            Event::new(
                "test",
                "tool",
                vec![ContentItem::ToolResult {
                    tool_call_id: "write".into(),
                    name: "write_file".into(),
                    status: ToolResultStatus::Success,
                    content: "写入成功".into(),
                }],
            ),
            Event::supplement("简单说明结果即可。".into()),
        ]);
        conversation.output = Some("已写入 report.md。".into());
        verify_deliverable(Some(&workspace), &mut conversation);
        assert_eq!(conversation.verified_files, ["report.md"]);
        assert!(conversation.verification_warning.is_none());
        Ok(())
    }

    #[test]
    fn an_unverified_save_claim_does_not_erase_code_or_a_valid_partial_delivery() {
        let answer = "已写入 `report.md`。\n已写入 `chart.html`。\n\n这是图表的草稿：\n```html\n<!-- 已写入 chart.html -->\n<div>图表</div>\n```";
        let retained = only_verified_claims(answer, &["report.md".into()]).unwrap();
        assert!(retained.contains("已写入 `report.md`"));
        assert!(!retained.contains("已写入 `chart.html`"));
        assert!(retained.contains("```html\n<!-- 已写入 chart.html -->\n<div>图表</div>\n```"));
        assert!(only_verified_claims("文件已生成。", &[]).is_none());
    }

    #[test]
    fn web_links_must_come_from_successful_results_in_the_current_turn() {
        let mut conversation = Conversation::default();
        for (role, content) in [
            ("user", "请联网查找来源"),
            ("assistant", "旧对话"),
            ("user", "再联网查一下"),
        ] {
            conversation.session.events.push(Event::new(
                "test",
                role,
                vec![ContentItem::Message {
                    role: role.into(),
                    content: content.into(),
                }],
            ));
        }
        let answer =
            "[原文](https://example.org/report#summary)，[假来源](https://example.org/invented)。";
        conversation.session.events.push(Event::new("test", "researcher", vec![
            ContentItem::ToolCall(ToolCall { tool_call_id: "lookup".into(), name: "web_search".into(), arguments: json!({}) }),
            ContentItem::ToolResult { tool_call_id: "lookup".into(), name: "web_search".into(), status: ToolResultStatus::Success,
                content: json!({"results":[{"url":"https://example.org/report","content":"Text mentioning https://example.org/invented"}]}).to_string() },
            ContentItem::Message { role: "assistant".into(), content: answer.into() },
        ]));
        conversation.output = Some(answer.into());
        verify_sources(&mut conversation);
        let output = conversation.output.unwrap();
        assert!(output.contains("https://example.org/report#summary"));
        assert!(!output.contains("https://example.org/invented"));
        assert!(conversation.source_warning.is_some());
        assert!(
            matches!(conversation.session.events.last().unwrap().content.last(), Some(ContentItem::Message { content, .. }) if content == &output)
        );
    }
}
