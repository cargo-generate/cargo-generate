#![doc = include_str!("../README.md")]
#![warn(
    //clippy::cargo_common_metadata,
    clippy::branches_sharing_code,
    clippy::cast_lossless,
    clippy::cognitive_complexity,
    clippy::get_unwrap,
    clippy::if_then_some_else_none,
    clippy::inefficient_to_string,
    clippy::match_bool,
    clippy::missing_const_for_fn,
    clippy::missing_panics_doc,
    clippy::option_if_let_else,
    clippy::redundant_closure,
    clippy::redundant_else,
    clippy::redundant_pub_crate,
    clippy::ref_binding_to_reference,
    clippy::ref_option_ref,
    clippy::same_functions_in_if_condition,
    clippy::unneeded_field_pattern,
    clippy::unnested_or_patterns,
    clippy::use_self,
)]

mod absolute_path;
mod app_config;
mod args;
mod config;
mod copy;
mod emoji;
mod favorites;
mod fetch;
mod filenames;
mod git;
mod hooks;
mod ignore_me;
mod include_exclude;
mod interactive;
mod post_processing;
mod progressbar;
mod project_variables;
mod template;
mod template_filters;
mod template_source;
mod template_variables;
mod ui;
mod user_parsed_input;
mod utils;
mod workspace_member;

pub use crate::app_config::{app_config_path, AppConfig};
pub use crate::favorites::list_favorites;
use crate::template::create_liquid_engine;
pub use args::*;

use anyhow::{anyhow, bail, Result};
use config::{Config, CONFIG_FILE_NAME};
use console::style;
use copy::copy_files_recursively_excluding;
use env_logger::fmt::Formatter;
use hooks::{execute_hooks, execute_hooks_from_directory, RhaiHooksContext};
use ignore_me::remove_dir_files;
use interactive::LIST_SEP;
use log::Record;
use project_variables::{StringEntry, TemplateSlots, VarInfo};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    env,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use user_parsed_input::UserParsedInput;
use workspace_member::WorkspaceMemberStatus;

/// Shorten a path for display: replace home dir with `~/`, abbreviate all
/// intermediate directories to their first character (after the dot of a
/// hidden directory), but keep the last two components (parent + leaf) intact.
///
/// Example: `/Users/me/workspaces/rust/cargo-generate-org/cargo-generate/foo`
///       -> `~/w/r/c/cargo-generate/foo`
fn shorten_path(path: &Path) -> String {
    let home_dir = home::home_dir();
    let path = home_dir
        .as_ref()
        .and_then(|home| {
            path.strip_prefix(home)
                .ok()
                .map(|p| PathBuf::from("~").join(p))
        })
        .unwrap_or_else(|| path.to_path_buf());

    let components: Vec<&std::ffi::OsStr> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();

    let len = components.len();
    if len <= 2 {
        return path.display().to_string();
    }

    // keep_count = 2: parent dir + leaf name
    let keep_count = 2;
    let mut parts: Vec<String> = Vec::with_capacity(len);

    // Check if path started with ~
    let has_tilde = path.starts_with("~");

    for (i, comp) in components.iter().enumerate() {
        let s = comp.to_string_lossy();
        if i == 0 && has_tilde && s == "~" {
            parts.push("~".to_string());
        } else if i < len - keep_count {
            // abbreviate to first char, after the dot of a hidden directory
            let kept = if s.starts_with('.') { 2 } else { 1 };
            parts.push(s.chars().take(kept).collect());
        } else {
            parts.push(s.to_string());
        }
    }

    let sep = std::path::MAIN_SEPARATOR;
    parts.join(&sep.to_string())
}

use crate::template_variables::{
    load_env_and_args_template_values, CrateName, ProjectDir, ProjectNameInput,
};
use crate::{project_variables::ConversionError, template_variables::ProjectName};

use self::config::TemplateConfig;
use self::hooks::evaluate_script;
use self::template::{create_liquid_object, set_project_name_variables, LiquidObjectResource};

/// Logging formatter function
pub fn log_formatter(
    buf: &mut Formatter,
    record: &Record,
) -> std::result::Result<(), std::io::Error> {
    writeln!(buf, "{}", record.args())
}

#[cfg(feature = "new-ui")]
fn random_intro() -> &'static str {
    if !ui::is_next() {
        return "cargo generate";
    }
    const INTROS: &[&str] = &[
        "🦀 Let's get Rusty!",
        "🧪 Brewing a fresh project...",
        "🚀 Generating awesomeness...",
        "🍳 Cooking up a new project...",
        "⚡ Forging your next masterpiece...",
    ];
    INTROS[fastrand::usize(..INTROS.len())]
}

#[cfg(not(feature = "new-ui"))]
const fn random_intro() -> &'static str {
    "cargo generate"
}

/// # Panics
pub fn generate(args: GenerateArgs) -> Result<PathBuf> {
    ui::use_next(args.try_new_ui);
    ui::intro(random_intro())?;

    match generate_inner(args) {
        Ok(path) => Ok(path),
        Err(e) => {
            let msg = format!("{e:#}");
            let msg = msg
                .trim_start_matches(emoji::ERROR.to_string().as_str())
                .trim();
            let _ = ui::outro_cancel(msg);
            Err(e)
        }
    }
}

fn generate_inner(args: GenerateArgs) -> Result<PathBuf> {
    let app_config = AppConfig::try_from(app_config_path(&args.config)?.as_path())?;

    // mash AppConfig and CLI arguments together into UserParsedInput
    let mut user_parsed_input = UserParsedInput::try_from_args_and_config(app_config, &args)?;
    user_parsed_input.ensure_git_feature_available()?;
    // let ENV vars provide values we don't have yet
    user_parsed_input
        .template_values_mut()
        .extend(load_env_and_args_template_values(&args)?);

    let fetched = fetch::prepare_local_template(&user_parsed_input)?;

    // read configuration in the template
    let mut config = Config::from_path(
        &locate_template_file(CONFIG_FILE_NAME, fetched.root(), fetched.template_dir()).ok(),
    )?;

    // the `--init` parameter may also be set by the template itself
    if config
        .template
        .as_ref()
        .and_then(|c| c.init)
        .unwrap_or(false)
        && !user_parsed_input.init
    {
        ui::warning("Template specifies --init, while not specified on the command line. Output location is affected!")?;

        user_parsed_input.init = true;
    };

    check_cargo_generate_version(&config)?;
    config.warn_about_misplaced_named_hooks();

    let (project_dir, hook_context) = expand_template(
        fetched.template_dir(),
        &mut config,
        &user_parsed_input,
        &args,
    )?;
    let (mut should_initialize_git, with_force) = {
        let vcs = &config
            .template
            .as_ref()
            .and_then(|t| t.vcs)
            .unwrap_or_else(|| user_parsed_input.vcs());

        (
            !vcs.is_none() && (!user_parsed_input.init || user_parsed_input.force_git_init()),
            user_parsed_input.force_git_init(),
        )
    };

    let final_hooks = config.get_final_hooks();
    let retained_hook_files = if final_hooks.is_empty() {
        Vec::new()
    } else {
        config
            .get_hook_files()
            .into_iter()
            .map(|file| fetched.template_dir().join(file))
            .collect()
    };
    let is_test = user_parsed_input.test();
    let target_path = if is_test {
        if !final_hooks.is_empty() {
            let context = RhaiHooksContext {
                destination_directory: fetched.template_dir().to_owned(),
                ..hook_context.clone()
            };
            execute_hooks(&context, &final_hooks)?;
        }
        remove_dir_files(retained_hook_files.iter(), false);
        test_expanded_template(fetched.template_dir(), args.other_args)?
    } else {
        let (project_path, generated_files) = copy_expanded_template(
            fetched.template_dir(),
            project_dir,
            user_parsed_input,
            &retained_hook_files,
        )?;

        let no_workspace = args.no_workspace
            || config
                .template
                .as_ref()
                .and_then(|template| template.no_workspace)
                .unwrap_or(false);
        if !no_workspace {
            match workspace_member::add_to_workspace(&project_path)? {
                WorkspaceMemberStatus::Added(workspace_cargo_toml) => {
                    should_initialize_git = with_force;
                    ui::info(format!(
                        "Project added as member to workspace `{}`",
                        workspace_cargo_toml.display()
                    ))?;
                }
                WorkspaceMemberStatus::AlreadyCoveredByGlob(_)
                | WorkspaceMemberStatus::Excluded(_)
                | WorkspaceMemberStatus::NoWorkspaceFound => {
                    // AlreadyCoveredByGlob: an existing glob (e.g. `crates/*`) already
                    // includes the new project, nothing to write. Silent, matching cargo new.
                    // Excluded: workspace_member::add_to_workspace already logged a warning.
                    // NoWorkspaceFound: not in a workspace, nothing to do.
                }
            }
        }

        // Only the files this run wrote: `--init` can expand a template into a
        // subtree of an existing project, whose other code is not ours to touch.
        if post_processing::fmt::should_format(&config, args.no_fmt) {
            post_processing::fmt::format_generated_files(&generated_files);
        }

        project_path
    };

    if should_initialize_git {
        ui::info("Initializing a fresh Git repository")?;
        git::init(&target_path, fetched.branch(), with_force)?;
    }

    if !is_test && !final_hooks.is_empty() {
        let context = RhaiHooksContext {
            working_directory: target_path.clone(),
            destination_directory: target_path.clone(),
            ..hook_context
        };
        execute_hooks_from_directory(&context, &final_hooks, fetched.template_dir())?;
    }

    ui::outro(format!(
        "Done! New project created {}",
        shorten_path(&target_path)
    ))?;

    Ok(target_path)
}

/// Move the expansion into place, returning the destination and every file
/// actually written there.
fn copy_expanded_template(
    template_dir: &Path,
    project_dir: PathBuf,
    user_parsed_input: UserParsedInput,
    retained_hook_files: &[PathBuf],
) -> Result<(PathBuf, Vec<PathBuf>)> {
    ui::info(format!(
        "Moving generated files into: {}",
        shorten_path(&project_dir)
    ))?;
    let generated_files = copy_files_recursively_excluding(
        template_dir,
        &project_dir,
        user_parsed_input.overwrite(),
        retained_hook_files,
    )?;

    Ok((project_dir, generated_files))
}

fn test_expanded_template(template_dir: &Path, args: Option<Vec<String>>) -> Result<PathBuf> {
    ui::info("Running \"cargo test\" ...")?;
    let (cmd, cmd_args) = std::env::var("CARGO_GENERATE_TEST_CMD").map_or_else(
        |_| (String::from("cargo"), vec![String::from("test")]),
        |env_test_cmd| {
            let mut split_cmd_args = env_test_cmd.split_whitespace().map(str::to_string);
            (
                split_cmd_args.next().unwrap(),
                split_cmd_args.collect::<Vec<String>>(),
            )
        },
    );
    std::process::Command::new(cmd)
        .current_dir(template_dir)
        .args(cmd_args)
        .args(args.unwrap_or_default())
        .spawn()?
        .wait()?
        .success()
        .then(PathBuf::new)
        .ok_or_else(|| anyhow!("{} Testing failed", emoji::ERROR))
}

fn locate_template_file(
    name: &str,
    template_base_folder: impl AsRef<Path>,
    template_folder: impl AsRef<Path>,
) -> Result<PathBuf> {
    let template_base_folder = template_base_folder.as_ref();
    let mut search_folder = template_folder.as_ref().to_path_buf();
    loop {
        let file_path = search_folder.join::<&str>(name);
        if file_path.exists() {
            return Ok(file_path);
        }
        if search_folder == template_base_folder {
            bail!("File not found within template");
        }
        search_folder = search_folder
            .parent()
            .ok_or_else(|| anyhow!("Reached root folder"))?
            .to_path_buf();
    }
}

fn expand_template(
    template_dir: &Path,
    config: &mut Config,
    user_parsed_input: &UserParsedInput,
    args: &GenerateArgs,
) -> Result<(PathBuf, RhaiHooksContext)> {
    let liquid_object = create_liquid_object(user_parsed_input)?;
    let context = RhaiHooksContext {
        liquid_object: liquid_object.clone(),
        allow_commands: user_parsed_input.allow_commands(),
        silent: user_parsed_input.silent(),
        working_directory: template_dir.to_owned(),
        destination_directory: user_parsed_input.destination().to_owned(),
    };

    // run init hooks - these won't have access to `crate_name`/`within_cargo_project`
    // variables, as these are not set yet. Furthermore, if `project-name` is set, it is the raw
    // user input!
    // The init hooks are free to set `project-name` (but it will be validated before further
    // use).
    execute_hooks(&context, &config.get_init_hooks())?;

    let project_name_input = ProjectNameInput::try_from((&liquid_object, user_parsed_input))?;
    let project_name = ProjectName::from((&project_name_input, user_parsed_input));
    let crate_name = CrateName::from(&project_name_input);
    let destination = ProjectDir::try_from((&project_name_input, user_parsed_input))?;
    if !user_parsed_input.init() {
        destination.create()?;
    }

    set_project_name_variables(&liquid_object, &destination, &project_name, &crate_name)?;

    ui::info(format!(
        "Destination: {}",
        shorten_path(destination.as_ref())
    ))?;
    ui::info(format!("project-name: {project_name}"))?;
    project_variables::show_project_variables_with_value(&liquid_object, config)?;

    // evaluate config for placeholders and and any that are undefined
    fill_placeholders_and_merge_conditionals(
        config,
        &liquid_object,
        user_parsed_input.template_values(),
        args,
    )?;
    add_missing_provided_values(&liquid_object, user_parsed_input.template_values())?;

    let context = RhaiHooksContext {
        liquid_object: Arc::clone(&liquid_object),
        destination_directory: destination.as_ref().to_owned(),
        ..context
    };

    // run pre-hooks
    execute_hooks(&context, &config.get_pre_hooks())?;

    // walk/evaluate the template
    let all_hook_files = config.get_hook_files();
    let mut template_config = config.template.take().unwrap_or_default();

    ignore_me::remove_unneeded_files(template_dir, &template_config.ignore, args.verbose)?;

    let rhai_filter_files = Arc::new(Mutex::new(vec![]));
    let rhai_engine = create_liquid_engine(
        template_dir.to_owned(),
        liquid_object.clone(),
        user_parsed_input.allow_commands(),
        user_parsed_input.silent(),
        rhai_filter_files.clone(),
    );
    let result = template::walk_dir(
        &mut template_config,
        template_dir,
        &all_hook_files,
        &liquid_object,
        rhai_engine,
        &rhai_filter_files,
        args.quiet,
    );

    match result {
        Ok(()) => (),
        Err(e) => {
            // Don't print the error twice
            if !args.quiet && args.continue_on_error {
                let _ = ui::warning(format!("{e}"));
            }
            if !args.continue_on_error {
                return Err(e);
            }
        }
    };

    // run post-hooks
    execute_hooks(&context, &config.get_post_hooks())?;

    // Remove hook and filter files no longer needed after expansion.
    // Hook files are configured as relative names, so anchor them to `template_dir`;
    // `remove_dir_files` checks `Path::exists`, which would otherwise resolve them
    // against the process CWD (the rhai filter files are already absolute).
    let rhai_filter_files = rhai_filter_files
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    // Final hooks execute after the copy. Keep their temporary sources and
    // earlier hook modules available, but exclude them from the output.
    let retained_hook_files: HashSet<_> = if config.get_final_hooks().is_empty() {
        HashSet::new()
    } else {
        all_hook_files
            .iter()
            .filter_map(|file| template_dir.join(file).canonicalize().ok())
            .collect()
    };
    remove_dir_files(
        all_hook_files
            .into_iter()
            .map(|hook_file| template_dir.join(hook_file))
            .chain(rhai_filter_files)
            .filter(|file| {
                retained_hook_files.is_empty()
                    || !file
                        .canonicalize()
                        .is_ok_and(|path| retained_hook_files.contains(&path))
            }),
        false,
    );

    config.template.replace(template_config);
    Ok((destination.as_ref().to_owned(), context))
}

/// Builtin placeholder names that are pre-populated by cargo-generate.
///
/// When a value with one of these names is supplied via `--define` (or the
/// equivalent env/values-file mechanisms), it overrides the value that was
/// derived automatically. An info message is emitted so that accidental
/// overrides don't go unnoticed.
const BUILTIN_PLACEHOLDER_NAMES: &[&str] = &[
    "authors",
    "username",
    "os-arch",
    "project-name",
    "crate_name",
    "crate_type",
    "within_cargo_project",
    "is_init",
];

/// Try to add all provided `template_values` to the `liquid_object`.
///
/// Values for which a placeholder exists should already be filled by
/// `fill_project_variables`; those are skipped here. Builtin placeholders
/// (see [`BUILTIN_PLACEHOLDER_NAMES`]) are intentionally overwritten so that
/// `--define authors=…` and friends work — an info message is logged whenever
/// this happens so accidental overrides are visible.
pub(crate) fn add_missing_provided_values(
    liquid_object: &LiquidObjectResource,
    template_values: &HashMap<String, toml::Value>,
) -> Result<(), anyhow::Error> {
    template_values.iter().try_for_each(|(k, v)| {
        let already_present =
            RefCell::borrow(&liquid_object.lock().unwrap()).contains_key(k.as_str());
        let is_builtin = BUILTIN_PLACEHOLDER_NAMES.contains(&k.as_str());

        // A non-builtin value that is already set was filled by placeholder
        // handling — don't clobber it.
        if already_present && !is_builtin {
            return Ok(());
        }

        let value = match v {
            toml::Value::String(content) => liquid_core::Value::Scalar(content.clone().into()),
            toml::Value::Boolean(content) => liquid_core::Value::Scalar((*content).into()),
            _ => anyhow::bail!(format!(
                "{} {}",
                emoji::ERROR,
                style("Unsupported value type. Only Strings and Booleans are supported.")
                    .bold()
                    .red(),
            )),
        };

        if already_present && is_builtin {
            let _ = ui::warning(format!(
                "Overriding builtin placeholder `{k}` with value from `--define`"
            ));
        }

        liquid_object
            .lock()
            .unwrap()
            .borrow_mut()
            .insert(k.clone().into(), value);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn read_default_variable_value_from_template(
    slot: &TemplateSlots,
) -> Result<String, ()> {
    let default_value = match &slot.var_info {
        VarInfo::Bool {
            default: Some(default),
        } => default.to_string(),
        VarInfo::String {
            entry: string_entry,
        } => match *string_entry.clone() {
            StringEntry {
                default: Some(default),
                ..
            } => default.clone(),
            _ => return Err(()),
        },
        VarInfo::Array { entry } => match &entry.default {
            Some(default) => default.join(LIST_SEP),
            None => return Err(()),
        },
        _ => return Err(()),
    };
    let (key, value) = (&slot.var_name, &default_value);
    let _ = ui::info(format!("{key}: {value:?} (default value from template)"));
    Ok(default_value)
}

/// Turn things into strings that can be turned into strings
/// Tables are not allowed and will be ignored
/// arrays are allowed but will be flattened like so
/// [[[[a,b],[[c]]],[[[d]]]]] => "a,b,c,d"
fn extract_toml_string(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(s) => Some(s.to_string()),
        toml::Value::Float(s) => Some(s.to_string()),
        toml::Value::Boolean(s) => Some(s.to_string()),
        toml::Value::Datetime(s) => Some(s.to_string()),
        toml::Value::Array(s) => Some(
            s.iter()
                .filter_map(extract_toml_string)
                .collect::<Vec<String>>()
                .join(LIST_SEP),
        ),
        toml::Value::Table(_) => None,
    }
}

// Evaluate the configuration, adding defined placeholder variables to the liquid object.
fn fill_placeholders_and_merge_conditionals(
    config: &mut Config,
    liquid_object: &LiquidObjectResource,
    template_values: &HashMap<String, toml::Value>,
    args: &GenerateArgs,
) -> Result<()> {
    let mut conditionals = config.conditional.take().unwrap_or_default();

    loop {
        // keep evaluating for placeholder variables as long new ones are added.
        project_variables::fill_project_variables(liquid_object, config, |slot| {
            let provided_value = template_values
                .get(&slot.var_name)
                .and_then(extract_toml_string);
            if provided_value.is_none() && args.silent {
                let default_value = match read_default_variable_value_from_template(slot) {
                    Ok(string) => string,
                    Err(()) => {
                        anyhow::bail!(ConversionError::MissingDefaultValueForPlaceholderVariable {
                            var_name: slot.var_name.clone()
                        })
                    }
                };
                interactive::variable(slot, Some(&default_value))
            } else {
                interactive::variable(slot, provided_value.as_ref())
            }
        })?;

        let placeholders_changed = conditionals
            .iter_mut()
            // filter each conditional config block by trueness of the expression, given the known variables
            .filter_map(|(key, cfg)| {
                evaluate_script::<bool>(liquid_object, key)
                    .ok()
                    .filter(|&r| r)
                    .map(|_| cfg)
            })
            .map(|conditional_template_cfg| {
                // append the conditional blocks configuration, returning true if any placeholders were added
                let template_cfg = config.template.get_or_insert_with(TemplateConfig::default);
                if let Some(mut extras) = conditional_template_cfg.include.take() {
                    template_cfg
                        .include
                        .get_or_insert_with(Vec::default)
                        .append(&mut extras);
                }
                if let Some(mut extras) = conditional_template_cfg.exclude.take() {
                    template_cfg
                        .exclude
                        .get_or_insert_with(Vec::default)
                        .append(&mut extras);
                }
                if let Some(mut extras) = conditional_template_cfg.ignore.take() {
                    template_cfg
                        .ignore
                        .get_or_insert_with(Vec::default)
                        .append(&mut extras);
                }
                if let Some(extra_placeholders) = conditional_template_cfg.placeholders.take() {
                    match config.placeholders.as_mut() {
                        Some(placeholders) => {
                            for (k, v) in extra_placeholders.0 {
                                placeholders.0.insert(k, v);
                            }
                        }
                        None => {
                            config.placeholders = Some(extra_placeholders);
                        }
                    };
                    return true;
                }
                false
            })
            .fold(false, |acc, placeholders_changed| {
                acc | placeholders_changed
            });

        if !placeholders_changed {
            break;
        }
    }

    Ok(())
}

fn check_cargo_generate_version(template_config: &Config) -> Result<(), anyhow::Error> {
    if let Config {
        template:
            Some(config::TemplateConfig {
                cargo_generate_version: Some(requirement),
                ..
            }),
        ..
    } = template_config
    {
        let version = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
        if !requirement.matches(&version) {
            bail!(
                "{} {} {} {} {}",
                emoji::ERROR,
                style("Required cargo-generate version not met. Required:")
                    .bold()
                    .red(),
                style(requirement).yellow(),
                style(" was:").bold().red(),
                style(version).yellow(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{extract_toml_string, shorten_path};
    use std::{fs, io::Write, path::Path};
    use tempfile::TempDir;

    pub fn create_file(
        base_path: &TempDir,
        path: impl AsRef<Path>,
        contents: impl AsRef<str>,
    ) -> anyhow::Result<()> {
        let path = base_path.path().join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        fs::File::create(&path)?.write_all(contents.as_ref().as_ref())?;
        Ok(())
    }

    #[test]
    fn shorten_path_keeps_the_dot_of_hidden_directories() {
        let home = home::home_dir().unwrap();
        let shortened = |path: &str| shorten_path(&home.join(path)).replace('\\', "/");

        assert_eq!(
            shortened(".cache/templates/my-project"),
            "~/.c/templates/my-project"
        );
        assert_eq!(shortened("work/rust/my-project"), "~/w/rust/my-project");
    }

    #[test]
    fn test_extract_toml_string() {
        assert_eq!(
            extract_toml_string(&toml::Value::Integer(42)),
            Some(String::from("42"))
        );
        assert_eq!(
            extract_toml_string(&toml::Value::Float(42.0)),
            Some(String::from("42"))
        );
        assert_eq!(
            extract_toml_string(&toml::Value::Boolean(true)),
            Some(String::from("true"))
        );
        assert_eq!(
            extract_toml_string(&toml::Value::Array(vec![
                toml::Value::Integer(1),
                toml::Value::Array(vec![toml::Value::Array(vec![toml::Value::Integer(2)])]),
                toml::Value::Integer(3),
                toml::Value::Integer(4),
            ])),
            Some(String::from("1,2,3,4"))
        );
        assert_eq!(
            extract_toml_string(&toml::Value::Table(toml::map::Map::new())),
            None
        );
    }
}
