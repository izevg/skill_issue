use std::{fs, path::PathBuf};

use skill_issue_adapters::{library_fs::ContainedLibraryFs, sqlite_store::SqliteStore};
use skill_issue_application::{
    library::{IndexDeps, ValidateDeps, index_library, validate_library},
    ports::{LibraryFsPort, RootKind, ScopedSkillRoot, StateStorePort},
};
use skill_issue_domain::safety::SkillIssueCode;

use crate::TestResult;

struct HygieneFixture {
    home: tempfile::TempDir,
    agents: PathBuf,
    root: ScopedSkillRoot,
}

impl HygieneFixture {
    fn new() -> TestResult<Self> {
        let home = tempfile::tempdir()?;
        let agents = home.path().join(".agents");
        fs::create_dir_all(&agents)?;
        let root = ScopedSkillRoot {
            root_path: agents.to_str().ok_or("Non-UTF-8 fixture path")?.into(),
            scope_root_id: "global".into(),
            scope_kind: RootKind::Global,
            project_key: None,
            priority: 10,
            portable_namespace: Some("global".into()),
        };
        Ok(Self { home, agents, root })
    }

    fn adapter(&self) -> TestResult<ContainedLibraryFs> {
        Ok(
            ContainedLibraryFs::new([self.root.clone()], self.home.path().join("backups"))?
                .with_cache_dir(self.home.path().join("cache"))?,
        )
    }

    fn missing_refs_across_validate_and_index(
        &self,
        fs_port: &ContainedLibraryFs,
    ) -> TestResult<(usize, Vec<String>, Vec<String>)> {
        let store = SqliteStore::open(self.home.path().join("state.db"))?;
        let roots = std::slice::from_ref(&self.root);
        let validated = validate_library(&ValidateDeps { fs: fs_port }, roots)?;
        let indexed = index_library(
            &IndexDeps {
                store: &store,
                fs: fs_port,
            },
            roots,
        )?;
        let persisted = store.load_governance_audit_snapshot("/proj")?.issues;
        let validate_missing = validated
            .entries
            .iter()
            .flat_map(|e| &e.diagnostics)
            .filter(|d| d.code == SkillIssueCode::ResourceMissingRef)
            .map(|d| d.message.clone())
            .collect();
        let index_missing = persisted
            .iter()
            .filter(|i| i.code == SkillIssueCode::ResourceMissingRef)
            .map(|i| i.message.clone())
            .collect();
        Ok((indexed.indexed_skills, validate_missing, index_missing))
    }
}

#[test]
fn cross_skill_relative_links_within_root_agree_across_validate_and_index() -> TestResult {
    // Arrange
    let fx = HygieneFixture::new()?;
    fs::create_dir_all(fx.agents.join("skills/da/power-bi/references"))?;
    fs::create_dir_all(fx.agents.join("skills/da/sibling/references"))?;
    fs::create_dir_all(fx.agents.join("skills/da/references"))?;
    fs::create_dir_all(fx.agents.join("skills/frontend-common"))?;
    fs::write(
        fx.agents.join("skills/da/power-bi/references/local.md"),
        "Local\n",
    )?;
    fs::write(
        fx.agents.join("skills/da/references/ticket-domain.md"),
        "Shared\n",
    )?;
    fs::write(
        fx.agents.join("skills/da/sibling/SKILL.md"),
        "---\nname: sibling\ndescription: Sibling\nkeywords: [sib]\n---\nBody\n",
    )?;
    fs::write(
        fx.agents.join("skills/da/power-bi/SKILL.md"),
        concat!(
            "---\nname: power-bi\ndescription: BI\nkeywords: [dax]\n---\n",
            "See [local](references), [sib](../sibling/SKILL.md), ",
            "[shared](../references/ticket-domain.md), [dir](../../frontend-common/), ",
            "and [missing](../nope/SKILL.md).\n"
        ),
    )?;
    let fs_port = fx.adapter()?;

    // Act
    let shared_exists =
        fs_port.path_exists_in_root(&fx.root, "skills/da/references/ticket-domain.md")?;
    let dir_exists = fs_port.path_exists_in_root(&fx.root, "skills/frontend-common/")?;
    let (indexed_skills, validate_missing, index_missing) =
        fx.missing_refs_across_validate_and_index(&fs_port)?;

    // Assert
    assert!(shared_exists);
    assert!(dir_exists);
    assert_eq!(indexed_skills, 2);
    assert_eq!(
        validate_missing,
        ["referenced resource '../nope/SKILL.md' does not exist"]
    );
    assert_eq!(index_missing, validate_missing);
    Ok(())
}

#[test]
#[cfg(unix)]
fn symlink_escape_outside_root_returns_false_and_emits_missing_resource_ref() -> TestResult {
    use std::os::unix::fs::symlink;

    // Arrange
    let fx = HygieneFixture::new()?;
    let outside = fx.home.path().join("outside-secret.md");
    fs::write(&outside, "secret\n")?;
    fs::create_dir_all(fx.agents.join("skills/demo"))?;
    symlink(&outside, fx.agents.join("skills/escaped.md"))?;
    fs::write(
        fx.agents.join("skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Demo\nkeywords: [demo]\n---\nSee [leak](../escaped.md).\n",
    )?;
    let fs_port = fx.adapter()?;

    // Act
    let exists = fs_port.path_exists_in_root(&fx.root, "skills/escaped.md")?;
    let (_, validate_missing, index_missing) =
        fx.missing_refs_across_validate_and_index(&fs_port)?;

    // Assert
    assert!(!exists);
    assert_eq!(
        validate_missing,
        ["referenced resource '../escaped.md' does not exist"]
    );
    assert_eq!(index_missing, validate_missing);
    Ok(())
}

#[test]
#[cfg(unix)]
fn root_self_link_symlink_returns_false_and_emits_missing_resource_ref() -> TestResult {
    use std::os::unix::fs::symlink;

    // Arrange
    let fx = HygieneFixture::new()?;
    fs::create_dir_all(fx.agents.join("skills/demo"))?;
    symlink("..", fx.agents.join("skills/root-link"))?;
    fs::write(
        fx.agents.join("skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Demo\nkeywords: [demo]\n---\nSee [alias](../root-link) and [up](../../).\n",
    )?;
    let fs_port = fx.adapter()?;

    // Act
    let exists = fs_port.path_exists_in_root(&fx.root, "skills/root-link")?;
    let (_, validate_missing, index_missing) =
        fx.missing_refs_across_validate_and_index(&fs_port)?;

    // Assert
    assert!(!exists);
    assert_eq!(
        validate_missing,
        [
            "referenced resource '../root-link' does not exist",
            "referenced resource '../../' does not exist",
        ]
    );
    assert_eq!(index_missing, validate_missing);
    Ok(())
}

#[test]
fn trailing_slash_directory_links_reject_regular_files_across_validate_and_index() -> TestResult {
    // Arrange
    let fx = HygieneFixture::new()?;
    fs::create_dir_all(fx.agents.join("skills/demo/references"))?;
    fs::create_dir_all(fx.agents.join("skills/examples/real"))?;
    fs::create_dir_all(fx.agents.join("skills/shared/sub"))?;
    fs::write(fx.agents.join("skills/demo/references/guide.md"), "Guide\n")?;
    fs::write(fx.agents.join("skills/shared/note.md"), "Note\n")?;
    fs::write(
        fx.agents.join("skills/examples/real/SKILL.md"),
        "---\nname: real\ndescription: Real\nkeywords: [real]\n---\nBody\n",
    )?;
    fs::write(
        fx.agents.join("skills/demo/SKILL.md"),
        concat!(
            "---\nname: demo\ndescription: Demo\nkeywords: [demo]\n---\n",
            "See [ok-local](references/), [bad-local](references/guide.md/), ",
            "[ok-dir](../examples/real/), [bad-file](../examples/real/SKILL.md/), ",
            "[ok-shared](../shared/sub/), and [bad-shared](../shared/note.md/).\n"
        ),
    )?;
    let fs_port = fx.adapter()?;

    // Act
    let dir_ok = fs_port.path_exists_in_root(&fx.root, "skills/examples/real/")?;
    let file_as_dir = fs_port.path_exists_in_root(&fx.root, "skills/examples/real/SKILL.md/")?;
    let shared_file_as_dir = fs_port.path_exists_in_root(&fx.root, "skills/shared/note.md/")?;
    let (indexed_skills, validate_missing, index_missing) =
        fx.missing_refs_across_validate_and_index(&fs_port)?;

    // Assert
    assert!(dir_ok);
    assert!(!file_as_dir);
    assert!(!shared_file_as_dir);
    assert_eq!(indexed_skills, 2);
    assert_eq!(
        validate_missing,
        [
            "referenced resource 'references/guide.md/' does not exist",
            "referenced resource '../examples/real/SKILL.md/' does not exist",
            "referenced resource '../shared/note.md/' does not exist",
        ]
    );
    assert_eq!(index_missing, validate_missing);
    Ok(())
}

#[test]
fn scan_suppresses_missing_skill_md_for_boilerplate_folders_only() -> TestResult {
    // Arrange
    let fx = HygieneFixture::new()?;
    fs::create_dir_all(
        fx.agents
            .join("skills/da/power-bi/examples/demo/build/manual/assets"),
    )?;
    fs::create_dir_all(fx.agents.join("skills/orphan-skill/references"))?;
    fs::create_dir_all(fx.agents.join("skills/da/power-bi/dax"))?;
    fs::write(
        fx.agents
            .join("skills/da/power-bi/examples/demo/build/manual/assets/logo.png"),
        b"png",
    )?;
    fs::write(
        fx.agents.join("skills/orphan-skill/references/guide.md"),
        "# Guide\n",
    )?;
    fs::write(
        fx.agents.join("skills/da/power-bi/dax/SKILL.md"),
        "---\nname: dax\ndescription: DAX\nkeywords: [dax]\n---\nBody\n",
    )?;
    let fs_port = fx.adapter()?;

    // Act
    let (skills, issues) = fs_port.scan_root_with_issues(&fx.root)?;
    let missing_paths: Vec<_> = issues
        .iter()
        .filter(|i| i.code == SkillIssueCode::MissingSkillMd)
        .map(|i| i.path.as_str())
        .collect();

    // Assert
    assert_eq!(
        skills
            .iter()
            .map(|s| s.rel_path.as_str())
            .collect::<Vec<_>>(),
        ["skills/da/power-bi/dax/SKILL.md"]
    );
    assert_eq!(missing_paths, ["skills/orphan-skill"]);
    Ok(())
}
