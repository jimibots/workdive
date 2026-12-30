//! Model bindings the quick panel can switch without leaving the HUD.
use super::*;
use crate::{
    config::{AppConfig, RoleRoute, effective_model_id},
    models::{CapabilityRole, Catalog},
};

/// The roles the panel can rebind. Decide stays on the CLI and TUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRole {
    Brain,
    Motor,
    Verify,
    Speech,
}

impl ModelRole {
    pub const ALL: [Self; 4] = [Self::Brain, Self::Motor, Self::Verify, Self::Speech];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Brain => "brain",
            Self::Motor => "motor",
            Self::Verify => "verify",
            Self::Speech => "speech",
        }
    }

    pub fn label(self) -> MsgKey {
        match self {
            Self::Brain => MsgKey::RoleBrain,
            Self::Motor => MsgKey::RoleMotor,
            Self::Verify => MsgKey::RoleVerify,
            Self::Speech => MsgKey::RoleSpeech,
        }
    }
}

/// One selectable binding for a role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    /// Provider name, or the built-in route name.
    pub name: String,
    /// The model override a `WithModel` binding would carry; None keeps the
    /// provider's own model (`Named`).
    pub override_model: Option<String>,
    /// The model shown next to the option, resolved from the provider.
    pub display_model: Option<String>,
    pub builtin: bool,
}

/// Current binding and candidate bindings for one role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleModels {
    pub role: ModelRole,
    /// The provider or built-in name currently bound.
    pub current: String,
    /// The model override currently bound, if the route carries one.
    pub model: Option<String>,
    pub options: Vec<ModelOption>,
}

pub fn builtin_key(name: &str) -> Option<MsgKey> {
    Some(match name {
        "disabled" => MsgKey::RouteDisabled,
        "local" => MsgKey::RouteLocal,
        "direct" => MsgKey::RouteDirect,
        "os" => MsgKey::RouteOs,
        "passthrough" => MsgKey::RoutePassthrough,
        _ => return None,
    })
}

pub fn is_builtin(name: &str) -> bool {
    builtin_key(name).is_some()
}

fn destinations(app: &AppConfig, role: ModelRole) -> Vec<String> {
    let mut names: Vec<String> = match role {
        ModelRole::Brain | ModelRole::Speech => vec!["disabled".into()],
        ModelRole::Motor => vec!["direct".into()],
        ModelRole::Verify => vec!["os".into(), "disabled".into()],
    };
    if role == ModelRole::Speech {
        let brain = app.routing.brain.provider();
        if let Some(provider) = app.providers.get(brain)
            && Catalog::builtin()
                .resolve_provider(brain, provider, CapabilityRole::Brain)
                .is_ok_and(|r| r.capabilities.duplex_audio)
        {
            names.push("passthrough".into());
        }
    }
    names.extend(
        app.providers
            .iter()
            .filter(|(_, provider)| provider.supports_role(role.as_str()))
            .map(|(name, _)| name.clone()),
    );
    names
}

/// Resolve the panel snapshot from a validated configuration.
pub fn models_from_config(app: &AppConfig) -> Vec<RoleModels> {
    ModelRole::ALL
        .into_iter()
        .map(|role| {
            let route = app
                .routing
                .get(role.as_str())
                .cloned()
                .unwrap_or_else(|| RoleRoute::Named("disabled".into()));
            let current = route.provider().to_owned();
            let model = match &route {
                RoleRoute::WithModel { model, .. } => Some(model.clone()),
                RoleRoute::Named(_) => None,
            };
            let mut names = destinations(app, role);
            if !names.iter().any(|name| name == &current) {
                names.insert(0, current.clone());
            }
            let options = names
                .into_iter()
                .map(|name| {
                    let builtin = is_builtin(&name);
                    let (override_model, display_model) = if builtin {
                        (None, None)
                    } else {
                        let configured = app
                            .providers
                            .get(&name)
                            .and_then(effective_model_id)
                            .map(str::to_owned);
                        match (&model, name == current) {
                            (Some(model), true) => (Some(model.clone()), Some(model.clone())),
                            _ => (None, configured),
                        }
                    };
                    ModelOption {
                        name,
                        override_model,
                        display_model,
                        builtin,
                    }
                })
                .collect();
            RoleModels {
                role,
                current,
                model,
                options,
            }
        })
        .collect()
}

impl QuickPanel {
    fn provider_text(&self, name: &str) -> String {
        builtin_key(name).map_or_else(
            || name.to_owned(),
            |key| I18nCatalog::new(self.settings.locale).text(key).to_owned(),
        )
    }

    /// The value shown next to a role: the bound provider and its model.
    pub fn role_value(&self, group: &RoleModels) -> String {
        let name = self.provider_text(&group.current);
        let model = group.model.clone().or_else(|| {
            group
                .options
                .iter()
                .find(|option| option.name == group.current)
                .and_then(|option| option.display_model.clone())
        });
        match model {
            Some(model) if !model.trim().is_empty() => format!("{name} / {model}"),
            _ => name,
        }
    }

    /// The title shown for a candidate binding.
    pub fn option_title(&self, option: &ModelOption) -> String {
        self.provider_text(&option.name)
    }

    /// The main-list value: the brain binding, which drives every turn.
    pub fn model_summary(&self) -> Option<String> {
        let group = self
            .models
            .iter()
            .find(|group| group.role == ModelRole::Brain)?;
        Some(self.role_value(group))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderConfig;

    fn provider(kind: &str, model: Option<&str>) -> ProviderConfig {
        ProviderConfig {
            kind: kind.into(),
            model: model.map(str::to_owned),
            ..Default::default()
        }
    }

    fn group(models: &[RoleModels], role: ModelRole) -> &RoleModels {
        models
            .iter()
            .find(|group| group.role == role)
            .expect("role present")
    }

    fn names(group: &RoleModels) -> Vec<&str> {
        group.options.iter().map(|o| o.name.as_str()).collect()
    }

    #[test]
    fn default_configuration_offers_only_the_builtin_routes() {
        let models = models_from_config(&AppConfig::default());
        assert_eq!(
            models.iter().map(|g| g.role).collect::<Vec<_>>(),
            ModelRole::ALL
        );
        assert_eq!(names(group(&models, ModelRole::Brain)), ["disabled"]);
        assert_eq!(names(group(&models, ModelRole::Speech)), ["disabled"]);
        assert_eq!(names(group(&models, ModelRole::Motor)), ["direct"]);
        assert_eq!(names(group(&models, ModelRole::Verify)), ["os", "disabled"]);
        for group in &models {
            assert!(group.model.is_none());
            assert!(group.options.iter().all(|o| o.builtin));
            assert!(group.options.iter().all(|o| o.display_model.is_none()));
            assert_eq!(group.current, group.options[0].name);
        }
        assert_eq!(ModelRole::Brain.as_str(), "brain");
        assert_eq!(ModelRole::Motor.label(), MsgKey::RoleMotor);
        assert!(is_builtin("passthrough") && !is_builtin("alpha"));
        assert_eq!(builtin_key("local"), Some(MsgKey::RouteLocal));
    }

    #[test]
    fn providers_are_offered_only_for_the_roles_they_support() {
        let mut app = AppConfig::default();
        app.providers
            .insert("alpha".into(), provider("deepseek-chat", None));
        app.providers.insert(
            "whisper".into(),
            provider("openai-transcribe", Some("whisper-1")),
        );
        app.providers.insert(
            "motorp".into(),
            provider("openai-grounding", Some("grab-x")),
        );

        let models = models_from_config(&app);
        assert_eq!(
            names(group(&models, ModelRole::Brain)),
            ["disabled", "alpha"]
        );
        assert_eq!(
            names(group(&models, ModelRole::Speech)),
            ["disabled", "whisper"]
        );
        assert_eq!(
            names(group(&models, ModelRole::Motor)),
            ["direct", "motorp"]
        );
        assert_eq!(
            names(group(&models, ModelRole::Verify)),
            ["os", "disabled", "alpha"]
        );

        let brain = group(&models, ModelRole::Brain);
        assert_eq!(
            brain.options[1].display_model.as_deref(),
            Some("deepseek-chat")
        );
        assert!(brain.options[1].override_model.is_none());
        let speech = group(&models, ModelRole::Speech);
        assert_eq!(
            speech.options[1].display_model.as_deref(),
            Some("whisper-1")
        );
        assert!(
            speech
                .options
                .iter()
                .all(|o| !o.builtin || o.override_model.is_none())
        );

        let mut panel = QuickPanel {
            models,
            ..Default::default()
        };
        panel.settings.locale = Locale::En;
        // The panel reports the provider name as written; built-ins are localized.
        assert_eq!(panel.model_summary().as_deref(), Some("Disabled"));
        panel.settings.locale = Locale::ZhCn;
        assert_ne!(panel.model_summary().as_deref(), Some("Disabled"));
        panel.settings.locale = Locale::En;
        assert_eq!(
            panel.role_value(group(&panel.models, ModelRole::Speech)),
            "Disabled"
        );
        assert_eq!(
            panel.role_value(group(&panel.models, ModelRole::Motor)),
            "Direct coords"
        );
        assert_eq!(
            panel.option_title(&group(&panel.models, ModelRole::Brain).options[0]),
            "Disabled"
        );
        assert_eq!(
            panel.option_title(&group(&panel.models, ModelRole::Brain).options[1]),
            "alpha"
        );
    }

    #[test]
    fn the_current_binding_keeps_its_model_override() {
        let mut app = AppConfig::default();
        app.providers
            .insert("alpha".into(), provider("deepseek-chat", None));
        app.routing.brain = RoleRoute::WithModel {
            provider: "alpha".into(),
            model: "deepseek-reasoner".into(),
        };
        let models = models_from_config(&app);
        let brain = group(&models, ModelRole::Brain);
        assert_eq!(brain.current, "alpha");
        assert_eq!(brain.model.as_deref(), Some("deepseek-reasoner"));
        let selected = &brain.options[1];
        assert_eq!(selected.name, "alpha");
        assert_eq!(
            selected.override_model.as_deref(),
            Some("deepseek-reasoner")
        );
        assert_eq!(selected.display_model.as_deref(), Some("deepseek-reasoner"));
        // Another provider offered for the same role carries no override.
        assert_eq!(brain.options[0].override_model, None);

        let panel = QuickPanel {
            models,
            ..Default::default()
        };
        assert_eq!(
            panel.model_summary().as_deref(),
            Some("alpha / deepseek-reasoner")
        );
    }

    #[test]
    fn an_unknown_current_binding_stays_selectable_at_the_front() {
        let mut app = AppConfig::default();
        app.routing.motor = "ghost".into();
        let models = models_from_config(&app);
        let motor = group(&models, ModelRole::Motor);
        assert_eq!(motor.current, "ghost");
        assert_eq!(names(motor), ["ghost", "direct"]);
        assert!(!motor.options[0].builtin);
        assert_eq!(motor.options[0].display_model, None);
        assert_eq!(motor.options[1].name, "direct");
    }

    #[test]
    fn passthrough_is_offered_only_after_a_duplex_brain() {
        let mut app = AppConfig::default();
        app.providers
            .insert("alpha".into(), provider("deepseek-chat", None));
        app.providers
            .insert("live".into(), provider("gemini-live", None));
        app.providers.insert(
            "whisper".into(),
            provider("openai-transcribe", Some("whisper-1")),
        );

        app.routing.brain = "alpha".into();
        let models = models_from_config(&app);
        assert_eq!(
            names(group(&models, ModelRole::Speech)),
            ["disabled", "live", "whisper"]
        );

        app.routing.brain = "live".into();
        let models = models_from_config(&app);
        assert_eq!(
            names(group(&models, ModelRole::Speech)),
            ["disabled", "passthrough", "live", "whisper"]
        );
        let passthrough = &group(&models, ModelRole::Speech).options[1];
        assert!(passthrough.builtin);
        assert!(
            group(&models, ModelRole::Brain)
                .options
                .iter()
                .any(|o| o.name == "live")
        );
    }
}
