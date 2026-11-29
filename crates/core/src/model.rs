//! Minimal, runtime-independent Discord HTTP Interactions data models.
//!
//! Unknown JSON fields are intentionally ignored (never `#[serde(deny_unknown_fields)]`) and
//! protocol enums include `Unknown(u8)` variants so Discord schema additions do not break
//! deserialization.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value, json};

use crate::builders::{AllowedMentions, Permissions};
use crate::multipart::{
    EncodedResponse, FileAttachment, encode_multipart, inject_attachment_metadata,
};

/// Message flag bit for ephemeral responses (only visible to the invoking user).
pub const FLAG_EPHEMERAL: u64 = 1 << 6;

/// Message flag bit for suppressing link embeds.
pub const FLAG_SUPPRESS_EMBEDS: u64 = 1 << 2;

/// Message flag bit for suppressing push/desktop notifications.
pub const FLAG_SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;

/// Message flag bit for enabling Discord Components v2 payloads.
pub const FLAG_IS_COMPONENTS_V2: u64 = 1 << 15;

/// Discord Snowflake epoch in milliseconds since UNIX epoch (2015-01-01T00:00:00.000Z).
pub const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

/// Discord interaction tokens remain valid for 15 minutes (900 seconds).
pub const INTERACTION_TOKEN_LIFETIME_SECS: i64 = 15 * 60;

/// Discord Interaction callback response type constants.
pub mod response_type {
    pub const PONG: u8 = 1;
    pub const CHANNEL_MESSAGE_WITH_SOURCE: u8 = 4;
    pub const DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE: u8 = 5;
    pub const DEFERRED_UPDATE_MESSAGE: u8 = 6;
    pub const UPDATE_MESSAGE: u8 = 7;
    pub const APPLICATION_COMMAND_AUTOCOMPLETE_RESULT: u8 = 8;
    pub const MODAL: u8 = 9;
}

/// A Discord 64-bit Snowflake identifier serialized as a JSON string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Snowflake(pub u64);

impl Snowflake {
    /// Returns the creation timestamp embedded in this Snowflake (milliseconds since UNIX epoch).
    pub const fn created_at_millis(self) -> u64 {
        (self.0 >> 22) + DISCORD_EPOCH_MS
    }

    /// Returns the creation timestamp embedded in this Snowflake (seconds since UNIX epoch).
    pub const fn created_at_unix_secs(self) -> i64 {
        (self.created_at_millis() / 1000) as i64
    }

    /// Creates a Snowflake representing a given UNIX timestamp in milliseconds (useful in tests).
    pub const fn from_unix_millis(unix_millis: u64) -> Self {
        let delta = unix_millis.saturating_sub(DISCORD_EPOCH_MS);
        Self(delta << 22)
    }
}

impl From<u64> for Snowflake {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<Snowflake> for u64 {
    fn from(value: Snowflake) -> Self {
        value.0
    }
}

impl fmt::Display for Snowflake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Snowflake {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u64>().map(Self)
    }
}

impl Serialize for Snowflake {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Snowflake {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse::<u64>().map(Snowflake).map_err(de::Error::custom)
    }
}

/// Top-level Discord Interaction type (`Interaction.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InteractionType {
    Ping,
    ApplicationCommand,
    MessageComponent,
    ApplicationCommandAutocomplete,
    ModalSubmit,
    Unknown(u8),
}

impl From<u8> for InteractionType {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::Ping,
            2 => Self::ApplicationCommand,
            3 => Self::MessageComponent,
            4 => Self::ApplicationCommandAutocomplete,
            5 => Self::ModalSubmit,
            other => Self::Unknown(other),
        }
    }
}

impl From<InteractionType> for u8 {
    fn from(value: InteractionType) -> Self {
        match value {
            InteractionType::Ping => 1,
            InteractionType::ApplicationCommand => 2,
            InteractionType::MessageComponent => 3,
            InteractionType::ApplicationCommandAutocomplete => 4,
            InteractionType::ModalSubmit => 5,
            InteractionType::Unknown(other) => other,
        }
    }
}

impl Serialize for InteractionType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for InteractionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

/// Discord Application Command type (`1 = ChatInput`, `2 = User`, `3 = Message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApplicationCommandType {
    ChatInput,
    User,
    Message,
    Unknown(u8),
}

impl From<u8> for ApplicationCommandType {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::ChatInput,
            2 => Self::User,
            3 => Self::Message,
            other => Self::Unknown(other),
        }
    }
}

impl From<ApplicationCommandType> for u8 {
    fn from(value: ApplicationCommandType) -> Self {
        match value {
            ApplicationCommandType::ChatInput => 1,
            ApplicationCommandType::User => 2,
            ApplicationCommandType::Message => 3,
            ApplicationCommandType::Unknown(other) => other,
        }
    }
}

impl Serialize for ApplicationCommandType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for ApplicationCommandType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

/// Discord Application Command Option type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandOptionType {
    SubCommand,
    SubCommandGroup,
    String,
    Integer,
    Boolean,
    User,
    Channel,
    Role,
    Mentionable,
    Number,
    Attachment,
    Unknown(u8),
}

impl From<u8> for CommandOptionType {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::SubCommand,
            2 => Self::SubCommandGroup,
            3 => Self::String,
            4 => Self::Integer,
            5 => Self::Boolean,
            6 => Self::User,
            7 => Self::Channel,
            8 => Self::Role,
            9 => Self::Mentionable,
            10 => Self::Number,
            11 => Self::Attachment,
            other => Self::Unknown(other),
        }
    }
}

impl From<CommandOptionType> for u8 {
    fn from(value: CommandOptionType) -> Self {
        match value {
            CommandOptionType::SubCommand => 1,
            CommandOptionType::SubCommandGroup => 2,
            CommandOptionType::String => 3,
            CommandOptionType::Integer => 4,
            CommandOptionType::Boolean => 5,
            CommandOptionType::User => 6,
            CommandOptionType::Channel => 7,
            CommandOptionType::Role => 8,
            CommandOptionType::Mentionable => 9,
            CommandOptionType::Number => 10,
            CommandOptionType::Attachment => 11,
            CommandOptionType::Unknown(other) => other,
        }
    }
}

impl Serialize for CommandOptionType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for CommandOptionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

/// Discord Message / Modal Component type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentType {
    ActionRow,
    Button,
    StringSelect,
    TextInput,
    UserSelect,
    RoleSelect,
    MentionableSelect,
    ChannelSelect,
    Label,
    Unknown(u8),
}

impl From<u8> for ComponentType {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::ActionRow,
            2 => Self::Button,
            3 => Self::StringSelect,
            4 => Self::TextInput,
            5 => Self::UserSelect,
            6 => Self::RoleSelect,
            7 => Self::MentionableSelect,
            8 => Self::ChannelSelect,
            18 => Self::Label,
            other => Self::Unknown(other),
        }
    }
}

impl From<ComponentType> for u8 {
    fn from(value: ComponentType) -> Self {
        match value {
            ComponentType::ActionRow => 1,
            ComponentType::Button => 2,
            ComponentType::StringSelect => 3,
            ComponentType::TextInput => 4,
            ComponentType::UserSelect => 5,
            ComponentType::RoleSelect => 6,
            ComponentType::MentionableSelect => 7,
            ComponentType::ChannelSelect => 8,
            ComponentType::Label => 18,
            ComponentType::Unknown(other) => other,
        }
    }
}

impl Serialize for ComponentType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for ComponentType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

/// Incoming Discord Interaction payload.
///
/// Any Discord fields not modeled explicitly are preserved losslessly inside `extra`, ensuring
/// forward compatibility and lossless conversion via `Interaction::to_twilight` (when the
/// `twilight-model` feature is enabled).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Interaction {
    pub id: Snowflake,
    pub application_id: Snowflake,
    #[serde(rename = "type")]
    pub kind: InteractionType,
    pub token: String,
    pub version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<Snowflake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<Snowflake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_permissions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

impl Interaction {
    /// Returns the UNIX timestamp (seconds) after which this interaction's token expires
    /// (15 minutes after the interaction Snowflake creation timestamp).
    pub const fn token_expires_at_unix(&self) -> i64 {
        self.id
            .created_at_unix_secs()
            .saturating_add(INTERACTION_TOKEN_LIFETIME_SECS)
    }

    /// Returns `true` if `now_unix` is at or past this interaction's 15-minute token lifetime.
    pub const fn is_token_expired(&self, now_unix: i64) -> bool {
        now_unix >= self.token_expires_at_unix()
    }

    /// Parses `self.data` as [`ApplicationCommandData`] for Application Command or Autocomplete
    /// interactions.
    pub fn command_data(&self) -> Result<Option<ApplicationCommandData>, serde_json::Error> {
        match self.kind {
            InteractionType::ApplicationCommand
            | InteractionType::ApplicationCommandAutocomplete => match &self.data {
                Some(data) => serde_json::from_value(data.clone()).map(Some),
                None => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// Parses `self.data` as [`MessageComponentData`] for Message Component interactions.
    pub fn component_data(&self) -> Result<Option<MessageComponentData>, serde_json::Error> {
        if self.kind != InteractionType::MessageComponent {
            return Ok(None);
        }
        match &self.data {
            Some(data) => serde_json::from_value(data.clone()).map(Some),
            None => Ok(None),
        }
    }

    /// Parses `self.data` as [`ModalSubmitData`] for Modal Submit interactions.
    pub fn modal_data(&self) -> Result<Option<ModalSubmitData>, serde_json::Error> {
        if self.kind != InteractionType::ModalSubmit {
            return Ok(None);
        }
        match &self.data {
            Some(data) => serde_json::from_value(data.clone()).map(Some),
            None => Ok(None),
        }
    }

    /// Extracts the invoking user from `member.user` (guild interaction) or `user` (DM / user
    /// context interaction).
    pub fn invoking_user(&self) -> Option<ResolvedUser> {
        if let Some(member_user) = self.member.as_ref().and_then(|m| m.get("user"))
            && let Ok(user) = serde_json::from_value::<ResolvedUser>(member_user.clone())
        {
            return Some(user);
        }
        self.user
            .as_ref()
            .and_then(|u| serde_json::from_value::<ResolvedUser>(u.clone()).ok())
    }

    /// Parses `self.app_permissions` into a [`Permissions`] bitfield.
    pub fn app_permissions_flags(&self) -> Option<Permissions> {
        self.app_permissions
            .as_deref()
            .and_then(|s| Permissions::from_discord_str(s).ok())
    }

    /// Parses `self.member["permissions"]` into a [`Permissions`] bitfield (for guild interactions).
    pub fn member_permissions_flags(&self) -> Option<Permissions> {
        self.member
            .as_ref()?
            .get("permissions")?
            .as_str()
            .and_then(|s| Permissions::from_discord_str(s).ok())
    }

    /// Converts this minimal interaction into a full [`twilight_model::application::interaction::Interaction`].
    #[cfg(feature = "twilight-model")]
    pub fn to_twilight(
        &self,
    ) -> Result<twilight_model::application::interaction::Interaction, serde_json::Error> {
        crate::twilight_compat::to_twilight_interaction(self)
    }
}

/// Parsed `Interaction.data` for `APPLICATION_COMMAND` and `APPLICATION_COMMAND_AUTOCOMPLETE`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplicationCommandData {
    pub id: Snowflake,
    pub name: String,
    #[serde(rename = "type", default = "default_chat_input")]
    pub kind: ApplicationCommandType,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    pub resolved: Option<ResolvedData>,
    pub target_id: Option<Snowflake>,
    pub guild_id: Option<Snowflake>,
}

const fn default_chat_input() -> ApplicationCommandType {
    ApplicationCommandType::ChatInput
}

/// Resolved command path including optional subcommand group and subcommand, plus leaf options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandPath<'a> {
    pub command: &'a str,
    pub group: Option<&'a str>,
    pub subcommand: Option<&'a str>,
    pub options: &'a [CommandOption],
}

impl CommandPath<'_> {
    /// Formats the canonical space-separated path (e.g. `"ping"`, `"admin ban"`, `"admin user ban"`).
    pub fn full_name(&self) -> String {
        match (self.group, self.subcommand) {
            (Some(group), Some(sub)) => format!("{} {} {}", self.command, group, sub),
            (None, Some(sub)) => format!("{} {}", self.command, sub),
            _ => self.command.to_owned(),
        }
    }
}

impl ApplicationCommandData {
    /// Traverses nested subcommand group / subcommand options and returns the leaf [`CommandPath`].
    pub fn command_path(&self) -> CommandPath<'_> {
        if let Some(first) = self.options.first() {
            match first.kind {
                CommandOptionType::SubCommandGroup => {
                    if let Some(sub) = first
                        .options
                        .first()
                        .filter(|opt| opt.kind == CommandOptionType::SubCommand)
                    {
                        return CommandPath {
                            command: &self.name,
                            group: Some(&first.name),
                            subcommand: Some(&sub.name),
                            options: &sub.options,
                        };
                    }
                    return CommandPath {
                        command: &self.name,
                        group: Some(&first.name),
                        subcommand: None,
                        options: &first.options,
                    };
                }
                CommandOptionType::SubCommand => {
                    return CommandPath {
                        command: &self.name,
                        group: None,
                        subcommand: Some(&first.name),
                        options: &first.options,
                    };
                }
                _ => {}
            }
        }

        CommandPath {
            command: &self.name,
            group: None,
            subcommand: None,
            options: &self.options,
        }
    }

    /// Returns the leaf options slice (unwrapping any subcommand group and subcommand).
    pub fn leaf_options(&self) -> &[CommandOption] {
        self.command_path().options
    }

    /// Finds a leaf option by name.
    pub fn option(&self, name: &str) -> Option<&CommandOption> {
        self.leaf_options().iter().find(|opt| opt.name == name)
    }

    /// Returns the string value of a leaf option.
    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.option(name).and_then(CommandOption::as_str)
    }

    /// Returns the integer (`i64`) value of a leaf option.
    pub fn get_i64(&self, name: &str) -> Option<i64> {
        self.option(name).and_then(CommandOption::as_i64)
    }

    /// Returns the floating-point (`f64`) value of a leaf option.
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        self.option(name).and_then(CommandOption::as_f64)
    }

    /// Returns the boolean value of a leaf option.
    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.option(name).and_then(CommandOption::as_bool)
    }

    /// Returns the [`Snowflake`] value of a leaf option (e.g. User/Role/Channel/Attachment).
    pub fn get_snowflake(&self, name: &str) -> Option<Snowflake> {
        self.option(name).and_then(CommandOption::as_snowflake)
    }

    /// Returns the currently focused option in an autocomplete interaction.
    pub fn focused_option(&self) -> Option<&CommandOption> {
        self.leaf_options()
            .iter()
            .find(|opt| opt.focused == Some(true))
    }

    /// Looks up a resolved user by the Snowflake value of a command option.
    pub fn resolved_user(&self, option_name: &str) -> Option<&ResolvedUser> {
        let id = self.get_snowflake(option_name)?;
        self.resolved.as_ref()?.users.get(&id)
    }

    /// Looks up a resolved role by the Snowflake value of a command option.
    pub fn resolved_role(&self, option_name: &str) -> Option<&ResolvedRole> {
        let id = self.get_snowflake(option_name)?;
        self.resolved.as_ref()?.roles.get(&id)
    }

    /// Looks up a resolved channel by the Snowflake value of a command option.
    pub fn resolved_channel(&self, option_name: &str) -> Option<&ResolvedChannel> {
        let id = self.get_snowflake(option_name)?;
        self.resolved.as_ref()?.channels.get(&id)
    }

    /// Looks up a resolved attachment by the Snowflake value of a command option.
    pub fn resolved_attachment(&self, option_name: &str) -> Option<&ResolvedAttachment> {
        let id = self.get_snowflake(option_name)?;
        self.resolved.as_ref()?.attachments.get(&id)
    }
}

/// A single option in an application command interaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandOption {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: CommandOptionType,
    pub value: Option<Value>,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    pub focused: Option<bool>,
}

impl CommandOption {
    pub fn as_str(&self) -> Option<&str> {
        self.value.as_ref()?.as_str()
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.value.as_ref()?.as_i64()
    }

    pub fn as_f64(&self) -> Option<f64> {
        self.value.as_ref()?.as_f64()
    }

    pub fn as_bool(&self) -> Option<bool> {
        self.value.as_ref()?.as_bool()
    }

    pub fn as_snowflake(&self) -> Option<Snowflake> {
        self.as_str()?.parse::<Snowflake>().ok()
    }
}

/// Resolved objects map attached to command or select-menu interactions (`data.resolved`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResolvedData {
    #[serde(default)]
    pub users: HashMap<Snowflake, ResolvedUser>,
    #[serde(default)]
    pub members: HashMap<Snowflake, Value>,
    #[serde(default)]
    pub roles: HashMap<Snowflake, ResolvedRole>,
    #[serde(default)]
    pub channels: HashMap<Snowflake, ResolvedChannel>,
    #[serde(default)]
    pub messages: HashMap<Snowflake, Value>,
    #[serde(default)]
    pub attachments: HashMap<Snowflake, ResolvedAttachment>,
}

/// Minimal user representation from Discord's `resolved.users` or `interaction.user`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedUser {
    pub id: Snowflake,
    pub username: String,
    pub global_name: Option<String>,
    pub discriminator: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub bot: bool,
}

/// Minimal role representation from Discord's `resolved.roles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRole {
    pub id: Snowflake,
    pub name: String,
    #[serde(default)]
    pub color: u32,
    #[serde(default)]
    pub position: i32,
    pub permissions: Option<String>,
}

/// Minimal channel representation from Discord's `resolved.channels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedChannel {
    pub id: Snowflake,
    #[serde(rename = "type")]
    pub kind: u8,
    pub name: Option<String>,
    pub permissions: Option<String>,
}

/// Minimal attachment representation from Discord's `resolved.attachments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAttachment {
    pub id: Snowflake,
    pub filename: String,
    pub content_type: Option<String>,
    pub size: u64,
    pub url: String,
    pub proxy_url: Option<String>,
}

/// Parsed `Interaction.data` for `MESSAGE_COMPONENT` interactions (buttons, select menus).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageComponentData {
    pub custom_id: String,
    pub component_type: ComponentType,
    #[serde(default)]
    pub values: Vec<String>,
    pub resolved: Option<ResolvedData>,
}

/// Parsed `Interaction.data` for `MODAL_SUBMIT` interactions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModalSubmitData {
    pub custom_id: String,
    #[serde(default)]
    pub components: Vec<Value>,
    pub resolved: Option<ResolvedData>,
}

impl ModalSubmitData {
    /// Extracts the string value of a text input field by its `custom_id`.
    ///
    /// Supports both classic `ActionRow { components: [TextInput] }` layouts and nested
    /// `Label { component: TextInput }` modal layouts.
    pub fn field_value(&self, custom_id: &str) -> Option<&str> {
        fn search<'a>(node: &'a Value, target: &str) -> Option<&'a str> {
            if node.get("custom_id").and_then(Value::as_str) == Some(target)
                && let Some(val) = node.get("value").and_then(Value::as_str)
            {
                return Some(val);
            }
            if let Some(children) = node.get("components").and_then(Value::as_array) {
                for child in children {
                    if let Some(found) = search(child, target) {
                        return Some(found);
                    }
                }
            }
            if let Some(child) = node.get("component")
                && let Some(found) = search(child, target)
            {
                return Some(found);
            }
            None
        }

        self.components.iter().find_map(|c| search(c, custom_id))
    }
}

/// Autocomplete choice entry returned inside a type `8` interaction response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutocompleteChoice {
    pub name: String,
    pub value: Value,
}

impl AutocompleteChoice {
    pub fn string(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: Value::String(value.into()),
        }
    }

    pub fn integer(name: impl Into<String>, value: i64) -> Self {
        Self {
            name: name.into(),
            value: json!(value),
        }
    }

    pub fn number(name: impl Into<String>, value: f64) -> Self {
        Self {
            name: name.into(),
            value: json!(value),
        }
    }
}

/// Response returned synchronously to Discord's HTTP Interaction POST request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InteractionResponse {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Optional file attachments encoded as `multipart/form-data` by [`Self::to_http_body`].
    #[serde(skip, default)]
    pub files: Vec<FileAttachment>,
}

impl InteractionResponse {
    /// Type `1` (`PONG`) response to a Discord `PING` interaction.
    pub fn pong() -> Self {
        Self {
            kind: response_type::PONG,
            data: None,
            files: Vec::new(),
        }
    }

    /// Type `4` (`CHANNEL_MESSAGE_WITH_SOURCE`) immediate message response.
    pub fn channel_message(content: impl Into<String>) -> Self {
        Self {
            kind: response_type::CHANNEL_MESSAGE_WITH_SOURCE,
            data: Some(json!({ "content": content.into() })),
            files: Vec::new(),
        }
    }

    /// Type `4` immediate ephemeral message response (only visible to the caller).
    pub fn ephemeral_message(content: impl Into<String>) -> Self {
        Self {
            kind: response_type::CHANNEL_MESSAGE_WITH_SOURCE,
            data: Some(json!({
                "content": content.into(),
                "flags": FLAG_EPHEMERAL,
            })),
            files: Vec::new(),
        }
    }

    /// Type `5` (`DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE`) ACK showing a thinking indicator.
    pub fn deferred() -> Self {
        Self {
            kind: response_type::DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE,
            data: None,
            files: Vec::new(),
        }
    }

    /// Type `5` ephemeral deferred ACK.
    ///
    /// Discord requires `FLAG_EPHEMERAL` to be specified at the deferred ACK step; it cannot be
    /// toggled later when editing the original message via follow-up webhook APIs.
    pub fn deferred_ephemeral() -> Self {
        Self {
            kind: response_type::DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE,
            data: Some(json!({ "flags": FLAG_EPHEMERAL })),
            files: Vec::new(),
        }
    }

    /// Type `6` (`DEFERRED_UPDATE_MESSAGE`) ACK for components to update the message later without
    /// showing a thinking state.
    pub fn deferred_update() -> Self {
        Self {
            kind: response_type::DEFERRED_UPDATE_MESSAGE,
            data: None,
            files: Vec::new(),
        }
    }

    /// Type `7` (`UPDATE_MESSAGE`) immediate edit of the message containing the component.
    pub fn update_message(content: impl Into<String>) -> Self {
        Self {
            kind: response_type::UPDATE_MESSAGE,
            data: Some(json!({ "content": content.into() })),
            files: Vec::new(),
        }
    }

    /// Type `8` (`APPLICATION_COMMAND_AUTOCOMPLETE_RESULT`) with raw JSON choices.
    pub fn autocomplete(choices: Value) -> Self {
        Self {
            kind: response_type::APPLICATION_COMMAND_AUTOCOMPLETE_RESULT,
            data: Some(json!({ "choices": choices })),
            files: Vec::new(),
        }
    }

    /// Type `8` autocomplete response from typed [`AutocompleteChoice`] entries.
    pub fn autocomplete_choices(choices: impl Into<Vec<AutocompleteChoice>>) -> Self {
        let choices = choices.into();
        Self {
            kind: response_type::APPLICATION_COMMAND_AUTOCOMPLETE_RESULT,
            data: Some(json!({ "choices": choices })),
            files: Vec::new(),
        }
    }

    /// Type `9` (`MODAL`) popup modal response. Must be returned immediately (cannot be deferred).
    pub fn modal(modal_data: Value) -> Self {
        Self {
            kind: response_type::MODAL,
            data: Some(modal_data),
            files: Vec::new(),
        }
    }

    /// Starts building a rich Type `4` (`CHANNEL_MESSAGE_WITH_SOURCE`) message response.
    pub fn message_builder() -> MessageResponseBuilder {
        MessageResponseBuilder::new(response_type::CHANNEL_MESSAGE_WITH_SOURCE)
    }

    /// Starts building a rich Type `7` (`UPDATE_MESSAGE`) component update response.
    pub fn update_message_builder() -> MessageResponseBuilder {
        MessageResponseBuilder::new(response_type::UPDATE_MESSAGE)
    }

    /// Starts building a Type `9` (`MODAL`) response.
    pub fn modal_builder(custom_id: impl Into<String>, title: impl Into<String>) -> ModalBuilder {
        ModalBuilder::new(custom_id, title)
    }

    /// Merges bitflags into `self.data["flags"]`.
    pub fn with_flags(mut self, flags: u64) -> Self {
        let obj = self
            .data
            .get_or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut();
        if let Some(map) = obj {
            let existing = map.get("flags").and_then(Value::as_u64).unwrap_or(0);
            map.insert("flags".to_owned(), json!(existing | flags));
        }
        self
    }

    /// Marks this response as ephemeral (`FLAG_EPHEMERAL`).
    pub fn with_ephemeral(self) -> Self {
        self.with_flags(FLAG_EPHEMERAL)
    }

    /// Appends a [`FileAttachment`] so adapters automatically respond with `multipart/form-data`.
    pub fn with_file(mut self, file: FileAttachment) -> Self {
        self.files.push(file);
        self
    }

    /// Appends multiple [`FileAttachment`] items to this response.
    pub fn with_files(mut self, files: impl IntoIterator<Item = FileAttachment>) -> Self {
        self.files.extend(files);
        self
    }

    /// Returns `true` if this response carries file attachments requiring `multipart/form-data`.
    pub fn has_files(&self) -> bool {
        !self.files.is_empty()
    }

    /// Encodes this response as `application/json` (when no files are attached) or RFC 7578
    /// `multipart/form-data` (`payload_json` + `files[n]`) when files are attached.
    pub fn to_http_body(&self) -> Result<EncodedResponse, serde_json::Error> {
        if self.files.is_empty() {
            return Ok(EncodedResponse::json(serde_json::to_vec(self)?));
        }

        let mut payload = self.clone();
        let data_obj = payload
            .data
            .get_or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut();
        if let Some(map) = data_obj {
            inject_attachment_metadata(map, &self.files);
        }
        let payload_json = serde_json::to_vec(&payload)?;
        Ok(encode_multipart(&payload_json, &self.files))
    }

    /// Converts a [`twilight_model::http::interaction::InteractionResponse`] into [`Self`].
    #[cfg(feature = "twilight-model")]
    pub fn from_twilight(
        response: &twilight_model::http::interaction::InteractionResponse,
    ) -> Result<Self, serde_json::Error> {
        crate::twilight_compat::from_twilight_response(response)
    }
}

/// Encoding abstraction for HTTP Interaction responses (`application/json` or `multipart/form-data`).
#[derive(Debug, Clone, PartialEq)]
pub enum ResponsePayload {
    Json(InteractionResponse),
    Multipart {
        response: InteractionResponse,
        files: Vec<FileAttachment>,
    },
}

impl ResponsePayload {
    /// Encodes the payload into an HTTP `Content-Type` header and raw body bytes.
    pub fn encode(&self) -> Result<EncodedResponse, serde_json::Error> {
        match self {
            Self::Json(resp) => resp.to_http_body(),
            Self::Multipart { response, files } => {
                let mut combined = response.clone();
                combined.files.extend(files.iter().cloned());
                combined.to_http_body()
            }
        }
    }
}

impl From<InteractionResponse> for ResponsePayload {
    fn from(mut response: InteractionResponse) -> Self {
        if response.files.is_empty() {
            Self::Json(response)
        } else {
            let files = std::mem::take(&mut response.files);
            Self::Multipart { response, files }
        }
    }
}

/// Fluent builder for rich message interaction responses (type `4` or `7`).
#[derive(Debug, Clone)]
pub struct MessageResponseBuilder {
    kind: u8,
    content: Option<String>,
    embeds: Vec<Value>,
    components: Vec<Value>,
    files: Vec<FileAttachment>,
    flags: u64,
    tts: Option<bool>,
    allowed_mentions: Option<Value>,
}

impl MessageResponseBuilder {
    pub fn new(kind: u8) -> Self {
        Self {
            kind,
            content: None,
            embeds: Vec::new(),
            components: Vec::new(),
            files: Vec::new(),
            flags: 0,
            tts: None,
            allowed_mentions: None,
        }
    }

    pub fn content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn embed(mut self, embed: Value) -> Self {
        self.embeds.push(embed);
        self
    }

    pub fn component(mut self, component: Value) -> Self {
        self.components.push(component);
        self
    }

    pub fn file(mut self, file: FileAttachment) -> Self {
        self.files.push(file);
        self
    }

    pub fn files(mut self, files: impl IntoIterator<Item = FileAttachment>) -> Self {
        self.files.extend(files);
        self
    }

    pub fn flags(mut self, flags: u64) -> Self {
        self.flags |= flags;
        self
    }

    pub fn ephemeral(mut self) -> Self {
        self.flags |= FLAG_EPHEMERAL;
        self
    }

    pub fn tts(mut self, tts: bool) -> Self {
        self.tts = Some(tts);
        self
    }

    pub fn allowed_mentions(mut self, allowed_mentions: Value) -> Self {
        self.allowed_mentions = Some(allowed_mentions);
        self
    }

    pub fn allowed_mentions_builder(mut self, allowed_mentions: AllowedMentions) -> Self {
        self.allowed_mentions = Some(allowed_mentions.build());
        self
    }

    pub fn build(self) -> InteractionResponse {
        let mut data = Map::new();
        if let Some(content) = self.content {
            data.insert("content".to_owned(), Value::String(content));
        }
        if !self.embeds.is_empty() {
            data.insert("embeds".to_owned(), Value::Array(self.embeds));
        }
        if !self.components.is_empty() {
            data.insert("components".to_owned(), Value::Array(self.components));
        }
        if self.flags != 0 {
            data.insert("flags".to_owned(), json!(self.flags));
        }
        if let Some(tts) = self.tts {
            data.insert("tts".to_owned(), Value::Bool(tts));
        }
        if let Some(am) = self.allowed_mentions {
            data.insert("allowed_mentions".to_owned(), am);
        }
        InteractionResponse {
            kind: self.kind,
            data: Some(Value::Object(data)),
            files: self.files,
        }
    }
}

/// Text input style for Discord modal components (`1 = Short`, `2 = Paragraph`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputStyle {
    Short = 1,
    Paragraph = 2,
}

/// Fluent builder for Discord popup modals (`type: 9`).
#[derive(Debug, Clone)]
pub struct ModalBuilder {
    custom_id: String,
    title: String,
    components: Vec<Value>,
}

impl ModalBuilder {
    pub fn new(custom_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            custom_id: custom_id.into(),
            title: title.into(),
            components: Vec::new(),
        }
    }

    /// Adds a single text input wrapped in an Action Row (`type: 1`).
    pub fn text_input(
        mut self,
        custom_id: impl Into<String>,
        label: impl Into<String>,
        style: TextInputStyle,
        required: bool,
    ) -> Self {
        self.components.push(json!({
            "type": 1,
            "components": [{
                "type": 4,
                "custom_id": custom_id.into(),
                "label": label.into(),
                "style": style as u8,
                "required": required,
            }]
        }));
        self
    }

    /// Adds a raw component object directly to the modal.
    pub fn raw_component(mut self, component: Value) -> Self {
        self.components.push(component);
        self
    }

    pub fn build(self) -> InteractionResponse {
        InteractionResponse::modal(json!({
            "custom_id": self.custom_id,
            "title": self.title,
            "components": self.components,
        }))
    }
}

/// Command definition payload used to export or register Discord Application Commands via
/// `PUT /api/v10/applications/{id}/commands`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandDefinition {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<ApplicationCommandType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CommandOptionDefinition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_member_permissions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integration_types: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contexts: Option<Vec<u8>>,
}

impl CommandDefinition {
    /// Creates a `CHAT_INPUT` (slash) command definition.
    pub fn chat_input(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: Some(description.into()),
            kind: Some(ApplicationCommandType::ChatInput),
            options: Vec::new(),
            default_member_permissions: None,
            integration_types: None,
            contexts: None,
        }
    }

    /// Creates a `USER` context-menu command definition.
    pub fn user(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            kind: Some(ApplicationCommandType::User),
            options: Vec::new(),
            default_member_permissions: None,
            integration_types: None,
            contexts: None,
        }
    }

    /// Creates a `MESSAGE` context-menu command definition.
    pub fn message(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            kind: Some(ApplicationCommandType::Message),
            options: Vec::new(),
            default_member_permissions: None,
            integration_types: None,
            contexts: None,
        }
    }

    pub fn option(mut self, option: CommandOptionDefinition) -> Self {
        self.options.push(option);
        self
    }

    pub fn default_member_permissions(mut self, permissions: impl Into<String>) -> Self {
        self.default_member_permissions = Some(permissions.into());
        self
    }
}

/// Option definition nested inside a [`CommandDefinition`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandOptionDefinition {
    #[serde(rename = "type")]
    pub kind: CommandOptionType,
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autocomplete: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<AutocompleteChoice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<CommandOptionDefinition>,
}

impl CommandOptionDefinition {
    pub fn new(
        kind: CommandOptionType,
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            name: name.into(),
            description: description.into(),
            required: None,
            autocomplete: None,
            choices: Vec::new(),
            options: Vec::new(),
        }
    }

    pub fn subcommand(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::SubCommand, name, description)
    }

    pub fn subcommand_group(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::SubCommandGroup, name, description)
    }

    pub fn string(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::String, name, description)
    }

    pub fn integer(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::Integer, name, description)
    }

    pub fn boolean(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::Boolean, name, description)
    }

    pub fn user(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::new(CommandOptionType::User, name, description)
    }

    pub fn required(mut self, required: bool) -> Self {
        self.required = Some(required);
        self
    }

    pub fn autocomplete(mut self, enabled: bool) -> Self {
        self.autocomplete = Some(enabled);
        self
    }

    pub fn choice(mut self, choice: AutocompleteChoice) -> Self {
        self.choices.push(choice);
        self
    }

    pub fn option(mut self, nested: CommandOptionDefinition) -> Self {
        self.options.push(nested);
        self
    }
}
