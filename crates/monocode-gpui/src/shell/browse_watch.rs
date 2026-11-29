//! Page watches (copilot-and-layers.md §8): what `browser_watch` makes. A
//! watch is an ordinary Automation of the scope's project, told apart by its
//! prompt ([`watch::PROMPT_HEADER`]); the scheduler runs it as it runs every
//! Automation, and a check that found nothing ([`watch::QUIET_REPLY`]) does
//! not notify the user.
use super::*;
use chrono::{Datelike, Timelike};
use monocode_core::automations::{
    Automation, AutomationTrigger, AutomationUpsert, DueAutomationRun, Service,
};
use monocode_core::browser::tools::watch;
use monocode_core::browser::{Scope, WatchEvery, WatchInfo, WatchSpec};

/// How late an hourly check may still run, in minutes: after the app was
/// closed for hours only the last missed check runs, not one an hour.
const HOURLY_GRACE_MINUTES: i64 = 50;

fn now_ms() -> i64 {
    monocode_core::time::now_ms().min(i64::MAX as u64) as i64
}

/// A saved Automation as a watch, if it is one.
fn watch_info(automation: &Automation) -> Option<WatchInfo> {
    let (url, what) = watch::parse_prompt(&automation.prompt)?;
    Some(WatchInfo {
        id: automation.id.clone(),
        name: automation.name.clone(),
        url,
        what,
        schedule: automation.trigger_label(),
        enabled: automation.enabled,
        next_run_at: automation.next_run_at,
        last_run_at: automation.last_run_at,
        last_status: automation.last_run_status.clone(),
        last_error: automation.last_run_error.clone(),
    })
}

/// The schedule of a watch: one time trigger.
fn watch_trigger(spec: &WatchSpec, check_now: bool) -> AutomationTrigger {
    let mut trigger = AutomationTrigger::new("time", spec.every.id());
    let now = chrono::Local::now();
    match spec.every {
        WatchEvery::Hourly => {
            // Checked now, the next check comes an hour later; else soon.
            let soon = if check_now { 0 } else { 2 };
            trigger.minute = match spec.at {
                Some((_, minute)) => i64::from(minute.min(59)),
                None => i64::from((now.minute() + soon) % 60),
            };
        }
        _ => {
            let (hour, minute) = spec.at.unwrap_or((9, 0));
            trigger.time = format!("{:02}:{:02}", hour.min(23), minute.min(59));
            trigger.day_of_week = match spec.day {
                Some(day) => i64::from(day.min(6)),
                None => i64::from(now.weekday().num_days_from_sunday()),
            };
        }
    }
    trigger
}

impl Shell {
    /// The Automations store: the scheduler's, else one opened for this call.
    fn watch_service(&self) -> Result<Arc<Mutex<Service>>, String> {
        if let Some(service) = &self.automation_state.service {
            return Ok(service.clone());
        }
        let path = locked(&self.store)?.database_path().to_path_buf();
        Service::open(&path).map(|service| Arc::new(Mutex::new(service)))
    }

    /// The agent and model a watch of `scope` runs with: its session's,
    /// else the project's defaults, as a new Automation's.
    fn watch_agent(&self, scope: &Scope, cx: &App) -> (String, String, HashMap<String, String>) {
        if let Some(summary) = self.session_summaries.get(&scope.session)
            && Kind::parse(&summary.provider).is_some()
        {
            let (model, model_settings) = (self.sessions.get(&scope.session))
                .map(|view| {
                    let settings = &view.read(cx).settings;
                    let mut model_settings = settings.model_settings.clone();
                    if let Some(effort) = &settings.effort {
                        (model_settings.entry("effort".into())).or_insert_with(|| effort.clone());
                    }
                    (settings.model.clone().unwrap_or_default(), model_settings)
                })
                .unwrap_or_default();
            return (summary.provider.clone(), model, model_settings);
        }
        let preferences = cx.try_global::<crate::settings::Preferences>();
        let project = preferences.and_then(|p| p.project_providers.get(&scope.project));
        let kind = (project.and_then(|p| p.provider.as_deref()))
            .or_else(|| preferences.and_then(|p| p.default_provider.as_deref()))
            .map(Kind::from_id)
            .unwrap_or(Kind::Codex);
        let model = (project.and_then(|p| p.models.get(kind.id())))
            .or_else(|| preferences.and_then(|p| p.default_models.get(kind.id())))
            .cloned()
            .unwrap_or_default();
        (kind.id().to_owned(), model, HashMap::new())
    }

    /// Saves `spec` as a watch of `scope`'s project, and starts its first
    /// check when asked to.
    pub(super) fn create_watch(
        &mut self,
        scope: &Scope,
        spec: &WatchSpec,
        cx: &mut Context<Self>,
    ) -> Result<WatchInfo, String> {
        let project = scope.project.clone();
        if project.is_empty() || !std::path::Path::new(&project).is_dir() {
            return Err("a watch belongs to a project folder, and this session has none".into());
        }
        let (harness, model, model_settings) = self.watch_agent(scope, cx);
        let mut draft = AutomationUpsert::new(project.clone(), harness, model);
        draft.model_settings = model_settings;
        draft.name = match spec.name.trim() {
            "" => format!("{}{}", watch::NAME_PREFIX, watch::site_name(&spec.url)),
            name => name.to_owned(),
        };
        draft.prompt = watch::prompt(
            &spec.url,
            &spec.what,
            &watch::notes_path(&project, &draft.id),
        );
        // In the project itself (no worktree), in one chat that remembers
        // the last check.
        draft.workspace_mode = "current".into();
        draft.reuse_session = true;
        draft.runtime_mode = "auto".into();
        if spec.every == WatchEvery::Hourly {
            draft.missed_run_grace_minutes = HOURLY_GRACE_MINUTES;
        }
        draft.triggers = Some(vec![watch_trigger(spec, spec.check_now)]);
        let now = now_ms();
        draft.sync_triggers(now);
        let service = self.watch_service()?;
        let (saved, run) = {
            let mut service = service
                .lock()
                .map_err(|_| "Automations are unavailable".to_owned())?;
            let saved = service.upsert(draft)?;
            let run = match spec.check_now {
                true => Some(service.run_now(&saved.id, now)?),
                false => None,
            };
            (saved, run)
        };
        if let Some(run) = run {
            self.launch_automation(
                DueAutomationRun {
                    automation: saved.clone(),
                    run,
                },
                false,
                cx,
            );
        }
        self.watches_changed(cx);
        watch_info(&saved).ok_or_else(|| "the watch was saved without its page".to_owned())
    }

    /// The watches of `scope`'s project, newest first.
    pub(super) fn project_watches(&self, scope: &Scope) -> Result<Vec<WatchInfo>, String> {
        Ok(self
            .project_watch_automations(scope)?
            .iter()
            .filter_map(watch_info)
            .collect())
    }

    fn project_watch_automations(&self, scope: &Scope) -> Result<Vec<Automation>, String> {
        let project = monocode_core::files::path_key(&scope.project);
        let automations = self
            .watch_service()?
            .lock()
            .map_err(|_| "Automations are unavailable".to_owned())?
            .list()?;
        Ok(automations
            .into_iter()
            .filter(|a| monocode_core::files::path_key(&a.cwd) == project)
            .filter(|a| watch::parse_prompt(&a.prompt).is_some())
            .collect())
    }

    /// Deletes watch `id` of `scope`'s project, with its notes file.
    pub(super) fn remove_watch(
        &mut self,
        scope: &Scope,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Result<WatchInfo, String> {
        let automation = (self.project_watch_automations(scope)?.into_iter())
            .find(|a| a.id == id)
            .ok_or_else(|| format!("this project has no watch {id}"))?;
        self.watch_service()?
            .lock()
            .map_err(|_| "Automations are unavailable".to_owned())?
            .delete(id)?;
        let _ = std::fs::remove_file(watch::notes_path(&automation.cwd, id));
        self.watches_changed(cx);
        watch_info(&automation).ok_or_else(|| "the watch had no page".to_owned())
    }

    /// The Automations view shows a new or removed watch.
    fn watches_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.automations {
            view.update(cx, |view, cx| view.refresh(cx));
        }
        cx.notify();
    }

    /// Whether a finished notice is an Automation's check that found
    /// nothing ([`watch::QUIET_REPLY`]): the user is not told of it.
    pub(super) fn quiet_automation_notice(
        &self,
        summary: &Session,
        category: &str,
        body: &str,
    ) -> bool {
        category == "agentFinished"
            && (self.automation_state.session_automations).contains_key(&summary.id)
            && watch::is_quiet_reply(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(every: WatchEvery, at: Option<(u8, u8)>, day: Option<u8>) -> WatchSpec {
        WatchSpec {
            url: "https://shop.test/".into(),
            what: "the price".into(),
            every,
            at,
            day,
            name: String::new(),
            check_now: true,
        }
    }

    #[test]
    fn a_watch_schedule_is_an_automation_trigger() {
        let hourly = watch_trigger(&spec(WatchEvery::Hourly, Some((0, 15)), None), true);
        assert_eq!(
            (hourly.kind.as_str(), hourly.schedule_kind.as_str()),
            ("time", "hourly")
        );
        assert_eq!(hourly.minute, 15);
        let weekly = watch_trigger(&spec(WatchEvery::Weekly, Some((8, 30)), Some(5)), true);
        assert_eq!(weekly.schedule_kind, "weekly");
        assert_eq!((weekly.time.as_str(), weekly.day_of_week), ("08:30", 5));
        let daily = watch_trigger(&spec(WatchEvery::Daily, None, None), true);
        assert_eq!(
            (daily.schedule_kind.as_str(), daily.time.as_str()),
            ("daily", "09:00")
        );
    }

    #[test]
    fn only_watch_prompts_are_watches() {
        let mut automation = Automation {
            id: "a1".into(),
            name: "Watch · shop.test".into(),
            prompt: watch::prompt(
                "https://shop.test/",
                "the price",
                "/p/.scratch/watches/a1.md",
            ),
            harness: "claude".into(),
            model: String::new(),
            model_settings: HashMap::new(),
            cwd: "/p".into(),
            workspace_mode: "current".into(),
            worktree_cwd: String::new(),
            session_folder_id: String::new(),
            reuse_session: true,
            runtime_mode: "auto".into(),
            trigger_kind: "time".into(),
            trigger_event: "hourly".into(),
            schedule_kind: "hourly".into(),
            minute: 5,
            time: "09:00".into(),
            day_of_week: 1,
            triggers: None,
            missed_run_grace_minutes: HOURLY_GRACE_MINUTES,
            enabled: true,
            next_run_at: 1,
            last_run_at: None,
            last_run_status: None,
            last_run_error: None,
            last_session_id: None,
            created_at: 0,
            updated_at: 0,
        };
        let info = watch_info(&automation).expect("a watch");
        assert_eq!(info.url, "https://shop.test/");
        assert_eq!(info.what, "the price");
        assert_eq!(info.schedule, "Hourly at :05");
        automation.prompt = "Summarize the PRs I review".into();
        assert!(watch_info(&automation).is_none());
    }
}
