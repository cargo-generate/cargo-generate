use crate::helpers::prelude::*;

const UNIX_MKDIR_ERROR_PATTERN: &str = r"System command `mkdir invalid_/.dir_name` failed to execute: mkdir: .*No such file or directory";

// Regression test for #1671: hook scripts must be removed from the generated
// output, and the removal must not touch a like-named file in the process CWD.
#[cfg(feature = "git")]
#[test]
fn it_removes_hook_files_from_output_without_touching_cwd() {
    let template = tempdir()
        .file(
            "post-script.rhai",
            indoc! {r#"
            file::rename("RENAME-ME", "renamed");
        "#},
        )
        .file("RENAME-ME", "content")
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            post = ["post-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    // The directory we run from contains a decoy with the same name as the hook.
    // Before the fix, the relative removal resolved against this CWD and deleted it.
    let dir = tempdir().file("post-script.rhai", "decoy").build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .current_dir(dir.path())
        .assert()
        .success();

    // The hook ran...
    assert!(dir.exists("script-project/renamed"));
    // ...the hook script is gone from the output...
    assert!(!dir.exists("script-project/post-script.rhai"));
    // ...and the like-named decoy in the CWD was left untouched.
    assert!(dir.exists("post-script.rhai"));
    assert!(dir.read("post-script.rhai").contains("decoy"));
}

// Regression test for https://github.com/cargo-generate/cargo-generate/issues/1613:
// a pre-script.rhai that renames the selected license file and deletes the
// rest must succeed when the template is pulled from a git source. The
// original report saw "OS Error 53 (Network Path was not found)" on Windows
// in this exact shape (mirrors
// https://github.com/Reloaded-Project/reloaded-templates-rust/blob/main/templates/general/pre-script.rhai).
#[cfg(feature = "git")]
#[test]
fn it_renames_and_deletes_files_from_git_source() {
    let template = tempdir()
        .file(
            "pre-script.rhai",
            indoc! {r#"
            let license = variable::get("license").to_lower();
            if license == "mit" {
                file::rename("LICENSE-MIT", "LICENSE");
                file::delete("LICENSE-APACHE");
            } else {
                file::rename("LICENSE-APACHE", "LICENSE");
                file::delete("LICENSE-MIT");
            }
        "#},
        )
        .file("LICENSE-MIT", "MIT License text")
        .file("LICENSE-APACHE", "Apache License text")
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [placeholders.license]
            type = "string"
            prompt = "license"
            default = "mit"

            [hooks]
            pre = ["pre-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("-d")
        .arg("license=mit")
        .current_dir(dir.path())
        .assert()
        .success();

    assert!(dir.exists("script-project/LICENSE"));
    assert!(!dir.exists("script-project/LICENSE-MIT"));
    assert!(!dir.exists("script-project/LICENSE-APACHE"));
    assert!(dir.read("script-project/LICENSE").contains("MIT"));
}

#[cfg(feature = "git")]
#[test]
fn it_runs_all_hook_types() {
    let template = tempdir()
        .file(
            "init-script.rhai",
            indoc! {r#"
            print("init-script has run");
        "#},
        )
        .file(
            "pre-script.rhai",
            indoc! {r#"
            file::rename("PRE-TEST", "PRE");
        "#},
        )
        .file(
            "post-script.rhai",
            indoc! {r#"
            file::rename("POST-TEST", "POST");
        "#},
        )
        .file(
            "system-script.rhai",
            indoc! {r#"
                let output = system::command("touch", ["touched_file"]);
            "#},
        )
        .file(
            "PRE-TEST",
            indoc! {r#"
            {{pre}};
        "#},
        )
        .file(
            "POST-TEST",
            indoc! {r#"
            {{post}};
        "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [template]
            exclude = ["PRE-TEST", "POST"]

            [hooks]
            init = ["init-script.rhai"]
            pre = ["pre-script.rhai"]
            post = ["post-script.rhai", "system-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("-d")
        .arg("pre=hello")
        .arg("-d")
        .arg("post=world")
        .arg("--allow-commands")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("init-script has run").from_utf8())
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("script-project/PRE"));
    assert!(dir.exists("script-project/POST"));

    assert!(dir.exists("script-project/touched_file"));

    assert!(dir.read("script-project/PRE").contains("hello"));
    assert!(dir.read("script-project/POST").contains("world"));
}

#[cfg(feature = "git")]
#[test]
fn it_runs_system_commands() {
    let template = tempdir()
        .file(
            "system-script.rhai",
            indoc! {r#"
                let output = system::command("touch", ["touched_file"]);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            post = ["system-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("--allow-commands")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("script-project/touched_file"));
}

#[cfg(feature = "git")]
#[test]
fn it_fails_to_prompt_for_system_commands_in_silent_mode() {
    let template = tempdir()
        .file(
            "system-script.rhai",
            indoc! {r#"
                let output = system::command("touch", ["touched_file"]);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            post = ["system-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("--silent")
        .current_dir(dir.path())
        .assert()
        .failure()
        // The error message should instruct the user on how to proceed with silent mode (i.e. by setting the allow flag).
        .stderr(predicates::str::contains("--allow-commands").from_utf8());
}

#[cfg(feature = "git")]
#[test]
fn it_fails_when_a_system_command_returns_non_zero_exit_code() {
    let template = tempdir()
        .file(
            "system-script.rhai",
            r#"let output = system::command("mkdir", ["invalid_/.dir_name"]);"#,
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                post = ["system-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("--allow-commands")
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(
            if cfg!(unix) {
                predicates::str::is_match(UNIX_MKDIR_ERROR_PATTERN)
                    .unwrap()
                    .from_utf8()
            } else {
                predicates::str::is_match(
                    r"System command `mkdir invalid_/.dir_name` failed to execute: The syntax of the command is incorrect\."
                ).unwrap().from_utf8()
            }
        );
}

#[test]
fn unix_mkdir_error_pattern_accepts_gnu_and_bsd_output() {
    let predicate = predicates::str::is_match(UNIX_MKDIR_ERROR_PATTERN).unwrap();
    assert!(predicate.eval(
        "System command `mkdir invalid_/.dir_name` failed to execute: mkdir: cannot create directory 'invalid_/.dir_name': No such file or directory"
    ));
    assert!(predicate.eval(
        "System command `mkdir invalid_/.dir_name` failed to execute: mkdir: invalid_: No such file or directory"
    ));
}

#[cfg(feature = "git")]
#[test]
fn it_fails_when_it_cant_execute_system_command() {
    let template = tempdir()
        .file(
            "system-script.rhai",
            indoc! {r#"
                let output = system::command("dummy_command_that_doesnt_exist", ["dummy_arg"]);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                post = ["system-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .arg("--allow-commands")
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(
            // TODO: This error message is different on MacOS and Linux. We should unify it.
            predicates::str::contains(if cfg!(target_os = "macos") {
                "dummy_command_that_doesnt_exist: command not found"
            } else if cfg!(target_os = "windows") {
                "is not recognized as an internal or external command"
            } else {
                "dummy_command_that_doesnt_exist: not found"
            })
            .from_utf8(),
        );
}

#[cfg(feature = "git")]
#[test]
fn it_can_change_case() {
    let template = tempdir()
        .file(
            "pre-script.rhai",
            indoc! {r#"
            print(to_kebab_case("kebab case"));
            print(to_lower_camel_case("lower camel case"));
            print(to_pascal_case("pascal case"));
            print(to_shouty_kebab_case("shouty kebab case"));
            print(to_shouty_snake_case("shouty snake case"));
            print(to_snake_case("snake case"));
            print(to_title_case("title case"));
            print(to_upper_camel_case("upper camel case"));
        "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            pre = ["pre-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("kebab-case"))
        .stderr(predicates::str::contains("lowerCamelCase"))
        .stderr(predicates::str::contains("PascalCase"))
        .stderr(predicates::str::contains("SHOUTY-KEBAB-CASE"))
        .stderr(predicates::str::contains("SHOUTY_SNAKE_CASE"))
        .stderr(predicates::str::contains("snake_case"))
        .stderr(predicates::str::contains("Title Case"))
        .stderr(predicates::str::contains("UpperCamelCase"));
}

#[cfg(feature = "git")]
#[test]
fn can_change_variables_from_pre_hook() {
    let template = tempdir()
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [placeholders]
            multi = {type = "array", prompt="??", choices=["a","b","c"], default=["a","b"]}
            [hooks]
            pre = ["pre-script.rhai"]
            "#},
        )
        .file(
            "pre-script.rhai",
            indoc! {r#"
                variable::set("foo", "bar");
                variable::set("multi", ["Q","b"]);
            "#},
        )
        .file(
            "PRE-TEST",
            indoc! {r#"
                {{foo}};
                {{multi}};
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .current_dir(dir.path())
        .arg("-d")
        .arg("multi=a,b")
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("script-project/PRE-TEST"));
    let pre_test = dir.read("script-project/PRE-TEST");
    assert!(pre_test.contains("bar"));
    assert!(pre_test.contains("Q"));
}

#[cfg(feature = "git")]
#[test]
fn init_hook_can_set_project_name() {
    let template = tempdir()
        .file(
            "init.rhai",
            indoc! {r#"
                variable::set("project-name", "ProjectBar");
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            init = ["init.rhai"]
            "#},
        )
        .file(
            "generated.txt",
            indoc! {r#"
            {{crate_name}}
        "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("project-bar/generated.txt"));
    assert!(dir
        .read("project-bar/generated.txt")
        .contains("project_bar"));
}

#[cfg(feature = "git")]
#[test]
fn init_hook_can_change_project_name_but_keeps_cli_name_for_destination() {
    let template = tempdir()
        .file(
            "init.rhai",
            indoc! {r#"
                variable::set("project-name", "bar");
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                init = ["init.rhai"]
            "#},
        )
        .file(
            "generated.txt",
            indoc! {r#"
                {{crate_name}}
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("foo")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("foo/generated.txt"));
    assert!(dir.read("foo/generated.txt").contains("bar"));
}

#[cfg(feature = "git")]
#[test]
fn init_hook_can_change_project_name_but_keeps_init_destination() {
    let template = tempdir()
        .file(
            "init.rhai",
            indoc! {r#"
                variable::set("project-name", "bar");
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
            [hooks]
            init = ["init.rhai"]
            "#},
        )
        .file(
            "generated.txt",
            indoc! {r#"
            {{crate_name}}
        "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("foo")
        .flag_init()
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("generated.txt"));
    assert!(dir.read("generated.txt").contains("bar"));
}

#[cfg(feature = "git")]
#[test]
fn rhai_filter_invokes_rhai_script() {
    let template = tempdir()
        .file(
            "filter-script.rhai",
            indoc! {r#"
                "content from RHAI"
            "#},
        )
        .file(
            "file_to_expand.txt",
            indoc! {r#"
                {{"filter-script.rhai"|rhai}}
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("filter-project")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done"));

    assert!(dir
        .read("filter-project/file_to_expand.txt")
        .contains("content from RHAI"));
}

#[cfg(feature = "git")]
#[test]
fn date_works() {
    let template = tempdir()
        .file(
            "init.rhai",
            indoc! {r#"
                let dt = system::date();
                variable::set("year", `${dt.year}`);
                variable::set("month", `${dt.month}`);
                variable::set("day", `${dt.day}`);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                init = ["init.rhai"]
            "#},
        )
        .file(
            "generated.txt",
            indoc! {r#"
                {{year}}-{{month}}-{{day}}
        "#},
        )
        .init_git()
        .build();
    let date = time::OffsetDateTime::now_utc();
    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("foo")
        .flag_init()
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("Done!").from_utf8());

    assert!(dir.exists("generated.txt"), "generated.txt didn't exist");
    let content = dir.read("generated.txt");
    let expected = format!("{}-{}-{}", date.year(), u8::from(date.month()), date.day());
    assert!(
        content.contains(&expected),
        "generated.txt didn't include `{expected}`:\n`{content}`"
    );
}

#[cfg(feature = "git")]
#[test]
fn missing_rhai_filter_fails_prints_warnings() {
    let template = tempdir()
        .file(
            "file_to_expand.txt",
            indoc! {r#"
                {{"filter-script.rhai"|rhai}}
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("filter-project")
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains(
            "Filter script filter-script.rhai not found",
        ));

    assert!(dir
        .read("filter-project/file_to_expand.txt")
        .contains(r#"{{"filter-script.rhai"|rhai}}"#));
}

#[cfg(feature = "git")]
#[test]
fn should_echo_something() {
    let template = tempdir()
        .file(
            "echo.rhai",
            indoc! {r#"
                system::command("echo", ["picard"]);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                init = ["echo.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("foo")
        .flag_allow_commands()
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("picard").from_utf8());
}

// Reproduction for https://github.com/cargo-generate/cargo-generate/issues/1388:
// a pre hook must be able to reach the just-copied template files in the temp
// working folder via `system::command`, mutate them there, and have the
// mutation flow through liquid templating into the final destination.
//
// Pipeline exercised:
//   1. template file `.github/workflows/ci.yml` lands in the temp working dir
//      as `name: ci\nrust: PLACEHOLDER_VERSION for {{project-name}}\n`
//   2. pre-hook intercepts via `sed` (system::command, CWD == temp working
//      dir) and rewrites `PLACEHOLDER_VERSION` -> `1.84.1`
//   3. templating runs on the mutated content, expanding `{{project-name}}`
//   4. the final destination file contains both changes
#[cfg(feature = "git")]
#[test]
#[cfg(unix)]
fn it_intercepts_and_mutates_template_files_from_pre_hook() {
    let template = tempdir()
        .file(
            ".github/workflows/ci.yml",
            "name: ci\nrust: PLACEHOLDER_VERSION for {{project-name}}\n",
        )
        .file(
            "pre-script.rhai",
            indoc! {r#"
                system::command("sed", ["-i.bak", "s/PLACEHOLDER_VERSION/1.84.1/g", ".github/workflows/ci.yml"]);
                system::command("rm", ["-f", ".github/workflows/ci.yml.bak"]);
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                pre = ["pre-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .flag_allow_commands()
        .current_dir(dir.path())
        .assert()
        .success();

    let final_content = dir.read("script-project/.github/workflows/ci.yml");
    // pre-hook intercepted (PLACEHOLDER_VERSION -> 1.84.1)...
    assert!(
        final_content.contains("rust: 1.84.1 for"),
        "pre-hook mutation did not reach destination: {final_content:?}",
    );
    // ...and templating ran on the mutated content ({{project-name}} -> script-project).
    assert!(
        final_content.contains("for script-project"),
        "liquid expansion did not run on mutated content: {final_content:?}",
    );
}

#[cfg(feature = "git")]
#[test]
fn it_shows_what_a_failing_script_printed() {
    let template = tempdir()
        .file(
            "init-script.rhai",
            indoc! {r#"
                print("checking the toolchain");
                abort("toolchain missing");
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                init = ["init-script.rhai"]
            "#},
        )
        .init_git()
        .build();

    let dir = tempdir().build();

    binary()
        .arg_git(template.path())
        .arg_name("script-project")
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains("checking the toolchain").from_utf8())
        .stderr(predicates::str::contains("toolchain missing").from_utf8());
}

// Regression test for https://github.com/cargo-generate/cargo-generate/issues/1827:
// a tracked symlink in the template must not let a pre-hook write outside the
// template checkout.
#[cfg(all(unix, feature = "git"))]
#[test]
fn it_rejects_pre_hook_writes_through_tracked_symlinks_outside_the_template() {
    let victim = tempdir().file("victim.txt", "original").build();

    let template = tempdir()
        .file(
            "pre-script.rhai",
            indoc! {r#"
                file::write("escape", "pwned");
            "#},
        )
        .file(
            "cargo-generate.toml",
            indoc! {r#"
                [hooks]
                pre = ["pre-script.rhai"]
            "#},
        )
        .symlink("escape", victim.path().join("victim.txt"))
        .init_git()
        .build();

    let dir = tempdir().build();

    let output = binary()
        .arg_git(template.path())
        .arg_name("symlink-project")
        .current_dir(dir.path())
        .output()
        .expect("failed to run cargo-generate");

    let victim_content = victim.read("victim.txt");
    let generation_outcome = if output.status.success() {
        "succeeded"
    } else {
        "failed"
    };
    assert!(
        !output.status.success() && victim_content == "original",
        "expected generation to fail and leave the victim untouched; instead generation {generation_outcome} and the victim is {victim_content:?}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Path must be inside template dir"),
        "generation failed for the wrong reason:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
}
