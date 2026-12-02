//! 从用户消息识别文件创建或写入意图，供桌面工具选择和交付验证复用。

use std::{path::Path, sync::LazyLock};

use anyhow::ensure;
use regex::Regex;

use crate::agent::{ContentItem, ExecutionContext};

pub fn latest_user_request(context: &ExecutionContext) -> Option<&str> {
    context
        .session
        .events
        .iter()
        .rev()
        .flat_map(|event| event.content.iter().rev())
        .find_map(|item| match item {
            ContentItem::Message { role, content } if role == "user" => Some(content.as_str()),
            _ => None,
        })
}

/// Yield prose outside code fences and quoted material.
pub fn prose_lines(text: &str) -> impl Iterator<Item = &str> {
    marked_prose_lines(text).filter_map(|(line, prose)| prose.then_some(line))
}

// 逐行标记文本是否处于引用或围栏内。文件名出现在示例代码中时，调用方可依据标记理解它的用途。
/// Pair each line with whether it belongs to prose outside fences and quotes.
pub fn marked_prose_lines(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut fence = None;
    text.lines().map(move |line| {
        let trimmed = line.trim_start();
        let marker = trimmed.as_bytes().first().copied().unwrap_or_default();
        let width = trimmed.bytes().take_while(|&byte| byte == marker).count();
        if let Some((open_marker, open_width)) = fence {
            if marker == open_marker && width >= open_width && trimmed[width..].trim().is_empty() {
                fence = None;
            }
            return (line, false);
        }
        if matches!(marker, b'\x60' | b'~') && width >= 3 {
            fence = Some((marker, width));
            return (line, false);
        }
        (line, !trimmed.starts_with('>'))
    })
}

fn explicit_chat_only_prose(prose: &str) -> bool {
    [
        "不要写入文件",
        "不要写文件",
        "不要创建文件",
        "不要改文件",
        "不用写文件",
        "不需要文件",
        "只在聊天",
        "只给代码",
        "只给示例",
        "do not write files",
        "without saving",
    ]
    .iter()
    .any(|phrase| prose.contains(phrase))
}

pub fn explicitly_chat_only(request: &str) -> bool {
    let prose = prose_lines(request)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    explicit_chat_only_prose(&prose)
}

pub fn chat_only(request: &str) -> bool {
    let prose = prose_lines(request)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    if explicit_chat_only_prose(&prose) {
        return true;
    }

    let discusses = [
        "我觉得",
        "我认为",
        "这样实现",
        "这样写",
        "复杂度",
        "算法思路",
        "分析这段",
        "这段代码",
        "分析一下",
        "解释一下",
        "讨论一下",
        "你怎么看",
        "what do you think",
        "time complexity",
    ]
    .iter()
    .any(|phrase| prose.contains(phrase));
    let asks_for_change = [
        "保存",
        "写入",
        "写到",
        "落盘",
        "导出",
        "交付",
        "产出",
        "生成",
        "创建",
        "新建",
        "修改",
        "修复",
        "改一下",
        "改成",
        "改为",
        "实现到",
        "帮我做",
        "帮我写",
        "请做一个",
        "请写一个",
        "save",
        "create",
        "generate",
        "write to",
        "edit ",
        "update ",
        "implement ",
        "patch ",
    ]
    .iter()
    .any(|phrase| prose.contains(phrase));
    discusses && !asks_for_change
}

pub(crate) fn standalone_html_delivery(request: &str) -> bool {
    static SINGLE_HTML_FILE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:一个|一份)[^。！？!?，,、;；]{0,48}html\s*(?:页面|文件)").unwrap()
    });
    let prose = prose_lines(request)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let contains = |terms: &[&str]| terms.iter().any(|term| prose.contains(term));
    contains(&["html"])
        && (contains(&[
            "单文件",
            "单个文件",
            "一个文件",
            "同一个文件",
            "single file",
            "single-file",
            "single html file",
            "standalone html",
        ]) || SINGLE_HTML_FILE.is_match(&prose))
        && contains(&[
            "保存", "交付", "创建", "生成", "输出", "write", "save", "create", "generate",
            "deliver",
        ])
        && !contains(&[
            "沙箱",
            "命令",
            "执行",
            "测试",
            "验证",
            "检查",
            "附件",
            "上传",
            "导入",
            "导出",
            "python",
            "bash",
            "powershell",
            "podman",
            "node.js",
            "npm",
            "sandbox",
            "command",
            "terminal",
            "execute",
            "run ",
            "test ",
            "export",
            "attachment",
            "upload",
        ])
        && !chat_only(request)
}

pub(crate) fn standalone_html_receipt_target(request: &str) -> Option<String> {
    if !standalone_html_delivery(request) {
        return None;
    }
    let prose = prose_lines(request).collect::<Vec<_>>().join(" ");
    let lower = prose.to_ascii_lowercase();
    if [
        "同时",
        "另外",
        "分别",
        "其次",
        "额外",
        "另附",
        "附上",
        "一并",
        "再生成",
        "多个",
        "文件夹",
        "说明",
        "解释",
        "讲解",
        "总结",
        "报告",
        "对比",
        "列出",
        "安装",
        "搜索",
        "核对",
        "验收",
        "然后",
        "接着",
        "接下来",
        "之后",
        "以后",
        "完成后",
        "保存后",
        "打开网页",
        "如果",
        "仅当",
        "also ",
        "separately",
        " then ",
        "explain",
        "summarize",
        "report",
        "compare",
        "verify",
        "inspect",
        "install",
        "research",
        "after saving",
        "after writing",
        "open it",
        "launch ",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
    {
        return None;
    }
    static FILE_PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[\w./\\-]+\.(?:html?|css|m?js|tsx?|json|xml|md|txt|svg|pdf|csv|png|zip)\b")
            .unwrap()
    });
    static DESTINATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:保存(?:为|到|至)|写(?:入|到|成)|save (?:as|to)|write to)\s*(?:工作区(?:根目录)?(?:下|内|里)?(?:的)?\s*)?[`“‘'"]?([\w./\\-]+\.html?)\b"#).unwrap()
    });
    let path = DESTINATION.captures(&prose)?.get(1)?.as_str();
    FILE_PATH
        .find_iter(&prose)
        .all(|found| found.as_str().eq_ignore_ascii_case(path))
        .then(|| path.to_owned())
}

pub(crate) fn check_html_rendering(
    request: &str,
    path: &Path,
    content: &str,
) -> anyhow::Result<()> {
    static NO_CANVAS_2D: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:不要使用|不要用|禁止(?:使用)?|不得使用|请勿使用|不使用|do not use|don't use|must not use|without (?:using )?|\bno\s+)[^\n。！？!?;；]{0,120}(?:2d\s*canvas|canvas\s*2d)").unwrap()
    });
    static INLINE_SCRIPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<script\b[^>]*>(.*?)</script\s*>").unwrap());
    static GET_CONTEXT_2D: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\.\s*getContext\s*(?:\?\.\s*)?\(\s*(?:"2d"|'2d'|`2d`)"#).unwrap()
    });
    let is_html = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if is_html && prose_lines(request).any(|line| NO_CANVAS_2D.is_match(line)) {
        ensure!(
            !INLINE_SCRIPT
                .captures_iter(content)
                .any(|script| GET_CONTEXT_2D.is_match(&script[1])),
            "请求明确禁止 2D Canvas，HTML 内联脚本调用了 getContext('2d')。文件未写入。请移除该调用，改用 WebGL 几何体、材质或 DataTexture。"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_delivery_preserves_explicit_execution_and_analysis() {
        let base = "请生成完整的单文件 HTML 待办清单，保存为 todo.html。";
        assert!(standalone_html_delivery(base));
        assert!(standalone_html_delivery(
            "Create a standalone HTML file with JavaScript."
        ));
        let pelican = "使用 Three.js 创建一个精致、可交互的 3D 网页场景：一只鹈鹕正在骑自行车。\n不要使用 SVG、2D Canvas、外部 3D 模型或预渲染动画。\n最终输出一个可以直接在现代浏览器中运行的完整 HTML 文件。";
        assert!(standalone_html_delivery(pelican));
        assert!(!standalone_html_delivery(&format!(
            "{pelican}请在沙箱中测试。"
        )));
        assert!(!standalone_html_delivery("创建两个完整 HTML 文件。"));
        for extra in [
            "随后用 Node.js 测试",
            "先读取附件",
            "用沙箱生成",
            "用命令验证",
        ] {
            assert!(!standalone_html_delivery(&format!("{base}{extra}")));
        }
        assert!(!standalone_html_delivery(
            "不需要文件，请解释单文件 HTML 怎样写。"
        ));
        assert!(!standalone_html_delivery("请生成一个 PNG。"));
    }

    #[test]
    fn local_receipt_requires_one_named_destination_without_other_actions() {
        let request = "请生成一个单文件 HTML 待办清单，保存为 `pages/todo.html`。";
        assert_eq!(
            standalone_html_receipt_target(request).as_deref(),
            Some("pages/todo.html")
        );
        for suffix in [
            "然后检查页面是否可以运行。",
            "另存为 backup.html。",
            "另外生成 styles.css。",
            "也生成 notes.txt。",
            "同时给出实现原理的说明。",
            "保存后打开网页。",
        ] {
            assert!(standalone_html_receipt_target(&format!("{request}{suffix}")).is_none());
        }
        assert!(standalone_html_receipt_target("请生成单文件 HTML").is_none());
    }

    #[test]
    fn discussion_ignores_actions_in_code_and_accepts_a_real_followup() {
        let fence = "\x60\x60\x60";
        let request = format!(
            "{fence}cpp\n// 把示例保存为 scratch.cpp\n{fence}\n我觉得这样实现会快点，直接边输入边做"
        );
        assert!(chat_only(&request));
        assert!(!chat_only(&format!("{request}。请按这个方案修改 main.cpp")));
        assert!(chat_only("只在聊天里给出代码，文件名可以是 main.cpp。"));
    }

    #[test]
    fn html_check_requires_an_explicit_rendering_constraint() {
        let path = Path::new("index.HTML");
        let canvas_2d = r#"<script>const ctx=canvas.getContext( "2d" );</script>"#;
        let request = "请交付 HTML。不要使用 SVG、2D Canvas、外部 3D 模型或预渲染动画。";
        assert!(check_html_rendering(request, path, canvas_2d).is_err());
        assert!(
            check_html_rendering("Write HTML without using 2D Canvas.", path, canvas_2d).is_err()
        );
        assert!(check_html_rendering("请用 2D Canvas 绘图。", path, canvas_2d).is_ok());
        let quoted = format!("> {request}\n把这段 API 调用写成页面中的示例。");
        assert!(check_html_rendering(&quoted, path, canvas_2d).is_ok());
        assert!(
            check_html_rendering(request, path, "<code>canvas.getContext('2d')</code>").is_ok()
        );
        assert!(
            check_html_rendering(request, path, "<script>gl=c.getContext('webgl2')</script>")
                .is_ok()
        );
    }
}
