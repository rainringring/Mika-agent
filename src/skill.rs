//! 扫描技能目录，解析 SKILL.md 的头部元数据，并为模型生成可用技能索引。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

// 扫描时先收集技能名称、描述和路径，供生成技能索引。
#[derive(Debug, Clone, PartialEq)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

pub fn parse_frontmatter(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut lines = content.lines();
    if lines.next().map(str::trim) != Some("---") {
        return map;
    }
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
            map.insert(k.trim().to_string(), v.to_string());
        }
    }
    map
}

pub fn load_skill(dir: &Path) -> Option<SkillInfo> {
    let content = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let fm = parse_frontmatter(&content);
    let name = fm.get("name").filter(|s| !s.is_empty())?.clone();
    let description = fm.get("description").filter(|s| !s.is_empty())?.clone();
    Some(SkillInfo {
        name,
        description,
        path: dir.to_path_buf(),
    })
}

pub fn discover_skills(skills_path: &Path) -> Vec<SkillInfo> {
    let Ok(entries) = std::fs::read_dir(skills_path) else {
        return vec![];
    };
    let mut skills: Vec<SkillInfo> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| load_skill(&p))
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

pub fn generate_skills_prompt(skills: &[SkillInfo], sandbox_path: &str) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "## Available Skills".to_string(),
        format!(
            "Skills are installed inside the sandbox at `{sandbox_path}`. Before using a skill, read its listed SKILL.md using bash_tool or execute_python; host file tools cannot access sandbox paths."
        ),
        String::new(),
    ];
    for s in skills {
        if let Some(dir) = s.path.file_name().and_then(|name| name.to_str()) {
            lines.push(format!(
                "- **{}**: {} (file: {}/{}/SKILL.md)",
                s.name,
                s.description,
                sandbox_path.trim_end_matches('/'),
                dir
            ));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_skills_and_uses_directory_name_in_prompt() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("actual-folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            "---\nname: display-name\ndescription: Do useful work: safely\n---\n# Instructions\n",
        )
        .unwrap();
        let skills = discover_skills(root.path());
        assert_eq!(skills.len(), 1);
        let prompt = generate_skills_prompt(&skills, "/skills");
        assert!(prompt.contains("display-name"));
        assert!(prompt.contains("/skills/actual-folder/SKILL.md"));
        assert!(prompt.contains("Do useful work: safely"));
    }
}
