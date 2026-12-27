use directories::BaseDirs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Discover `SKILL.md` bundles across `.isli/skills/`, `.claude/skills/`, `.agents/skills/`,
/// and global `~/.isli/skills/`. Uses progressive disclosure (only loaded on demand via `/skill`).
pub fn discover_skills(workspace: &Path) -> Vec<SkillEntry> {
    let mut roots = vec![
        workspace.join(".isli").join("skills"),
        workspace.join(".claude").join("skills"),
        workspace.join(".agents").join("skills"),
    ];
    if let Some(b) = BaseDirs::new() {
        roots.push(b.home_dir().join(".isli").join("skills"));
    }

    let mut skills = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path().join("SKILL.md");
            if !p.is_file() {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&p) {
                let fallback_name = entry.file_name().to_string_lossy().to_string();
                let (name, desc) = parse_skill_header(&raw, &fallback_name);
                if !skills.iter().any(|s: &SkillEntry| s.name == name) {
                    skills.push(SkillEntry {
                        name,
                        description: desc,
                        path: p,
                    });
                }
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

pub fn load_skill_body(workspace: &Path, name: &str) -> Option<String> {
    let skills = discover_skills(workspace);
    let found = skills.into_iter().find(|s| s.name == name)?;
    std::fs::read_to_string(found.path).ok()
}

/// Load custom slash commands from `.isli/commands/<name>.md` or `.claude/commands/<name>.md`.
pub fn load_custom_command(workspace: &Path, name: &str) -> Option<String> {
    let clean: String = name
        .trim_start_matches('/')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let candidates = [
        workspace.join(".isli").join("commands").join(format!("{clean}.md")),
        workspace.join(".claude").join("commands").join(format!("{clean}.md")),
    ];
    for c in candidates {
        if let Ok(txt) = std::fs::read_to_string(&c) {
            return Some(txt);
        }
    }
    None
}

fn parse_skill_header(raw: &str, fallback: &str) -> (String, String) {
    let mut name = fallback.to_string();
    let mut desc = String::new();
    if let Some(rest) = raw.strip_prefix("---") {
        if let Some(end) = rest.find("---") {
            for line in rest[..end].lines() {
                if let Some(v) = line.strip_prefix("name:") {
                    name = v.trim().trim_matches('"').to_string();
                } else if let Some(v) = line.strip_prefix("description:") {
                    desc = v.trim().trim_matches('"').to_string();
                }
            }
        }
    }
    if desc.is_empty() {
        desc = raw
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with("---"))
            .unwrap_or("")
            .trim()
            .chars()
            .take(80)
            .collect();
    }
    (name, desc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn discovers_and_loads_skill() {
        let dir = tempdir().unwrap();
        let sk = dir.path().join(".isli").join("skills").join("deploy");
        std::fs::create_dir_all(&sk).unwrap();
        std::fs::write(
            sk.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy helper\n---\nRun cargo build --release",
        )
        .unwrap();
        let list = discover_skills(dir.path());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "deploy");
        assert!(load_skill_body(dir.path(), "deploy").unwrap().contains("cargo build"));
    }
}
