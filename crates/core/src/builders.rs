//! Zero-dependency fluent builders for Discord Permissions, Embeds, Buttons, Select Menus,
//! Action Rows, and Allowed Mentions.

use std::ops::{BitAnd, BitOr, BitOrAssign};

use serde_json::{Map, Value, json};

use crate::model::Snowflake;

/// Discord permission bitflags (`u64`), parsed from Discord's stringified permission bitfields
/// (`interaction.app_permissions`, `member.permissions`, `role.permissions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Permissions(pub u64);

impl Permissions {
    pub const NONE: Self = Self(0);
    pub const CREATE_INSTANT_INVITE: Self = Self(1 << 0);
    pub const KICK_MEMBERS: Self = Self(1 << 1);
    pub const BAN_MEMBERS: Self = Self(1 << 2);
    pub const ADMINISTRATOR: Self = Self(1 << 3);
    pub const MANAGE_CHANNELS: Self = Self(1 << 4);
    pub const MANAGE_GUILD: Self = Self(1 << 5);
    pub const ADD_REACTIONS: Self = Self(1 << 6);
    pub const VIEW_AUDIT_LOG: Self = Self(1 << 7);
    pub const VIEW_CHANNEL: Self = Self(1 << 10);
    pub const SEND_MESSAGES: Self = Self(1 << 11);
    pub const MANAGE_MESSAGES: Self = Self(1 << 13);
    pub const EMBED_LINKS: Self = Self(1 << 14);
    pub const ATTACH_FILES: Self = Self(1 << 15);
    pub const READ_MESSAGE_HISTORY: Self = Self(1 << 16);
    pub const MENTION_EVERYONE: Self = Self(1 << 17);
    pub const USE_EXTERNAL_EMOJIS: Self = Self(1 << 18);
    pub const MANAGE_NICKNAMES: Self = Self(1 << 27);
    pub const MANAGE_ROLES: Self = Self(1 << 28);
    pub const MANAGE_WEBHOOKS: Self = Self(1 << 29);
    pub const USE_APPLICATION_COMMANDS: Self = Self(1 << 31);
    pub const MANAGE_THREADS: Self = Self(1 << 34);
    pub const SEND_MESSAGES_IN_THREADS: Self = Self(1 << 38);
    pub const MODERATE_MEMBERS: Self = Self(1 << 40);

    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Parses Discord's decimal string representation of a permission bitfield.
    pub fn from_discord_str(s: &str) -> Result<Self, std::num::ParseIntError> {
        s.parse::<u64>().map(Self)
    }

    /// Serializes this permission bitfield to Discord's decimal string format.
    pub fn to_discord_string(self) -> String {
        self.0.to_string()
    }

    /// Returns `true` if all bits in `other` are set on `self` (or if `self` has `ADMINISTRATOR`).
    pub const fn contains_effective(self, required: Self) -> bool {
        (self.0 & Self::ADMINISTRATOR.0) != 0 || self.contains(required)
    }

    /// Returns `true` if every bit in `other` is set on `self` (strict bitmask check).
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Permissions {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for Permissions {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Permissions {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        self.intersection(rhs)
    }
}

/// Fluent builder for Discord `allowed_mentions` objects to avoid accidental mass pings.
#[derive(Debug, Clone, Default)]
pub struct AllowedMentions {
    parse: Vec<&'static str>,
    users: Vec<Snowflake>,
    roles: Vec<Snowflake>,
    replied_user: Option<bool>,
}

impl AllowedMentions {
    /// Disables all mention notifications (`{"parse": []}`).
    pub fn none() -> Self {
        Self::default()
    }

    /// Allows `@everyone` and `@here` mentions.
    pub fn allow_everyone(mut self) -> Self {
        if !self.parse.contains(&"everyone") {
            self.parse.push("everyone");
        }
        self
    }

    /// Allows mentioning all users in content.
    pub fn allow_all_users(mut self) -> Self {
        if !self.parse.contains(&"users") {
            self.parse.push("users");
        }
        self
    }

    /// Allows mentioning all roles in content.
    pub fn allow_all_roles(mut self) -> Self {
        if !self.parse.contains(&"roles") {
            self.parse.push("roles");
        }
        self
    }

    /// Allows mentioning specific user IDs only.
    pub fn users(mut self, ids: impl IntoIterator<Item = Snowflake>) -> Self {
        self.users.extend(ids);
        self
    }

    /// Allows mentioning specific role IDs only.
    pub fn roles(mut self, ids: impl IntoIterator<Item = Snowflake>) -> Self {
        self.roles.extend(ids);
        self
    }

    /// Controls whether the author of a replied-to message is pinged.
    pub fn replied_user(mut self, ping: bool) -> Self {
        self.replied_user = Some(ping);
        self
    }

    pub fn build(self) -> Value {
        let mut obj = Map::new();
        obj.insert("parse".to_owned(), json!(self.parse));
        if !self.users.is_empty() {
            obj.insert("users".to_owned(), json!(self.users));
        }
        if !self.roles.is_empty() {
            obj.insert("roles".to_owned(), json!(self.roles));
        }
        if let Some(replied_user) = self.replied_user {
            obj.insert("replied_user".to_owned(), Value::Bool(replied_user));
        }
        Value::Object(obj)
    }
}

/// Fluent builder for Discord rich Embed objects.
#[derive(Debug, Clone, Default)]
pub struct EmbedBuilder {
    fields: Map<String, Value>,
    embed_fields: Vec<Value>,
}

impl EmbedBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.fields
            .insert("title".to_owned(), Value::String(title.into()));
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.fields
            .insert("description".to_owned(), Value::String(description.into()));
        self
    }

    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.fields
            .insert("url".to_owned(), Value::String(url.into()));
        self
    }

    /// Sets the embed sidebar color (24-bit RGB integer, e.g. `0x5865F2`).
    pub fn color(mut self, color: u32) -> Self {
        self.fields
            .insert("color".to_owned(), json!(color & 0xFF_FFFF));
        self
    }

    /// Sets an ISO-8601 timestamp string (e.g. `"2026-11-28T18:00:00Z"`).
    pub fn timestamp(mut self, iso8601: impl Into<String>) -> Self {
        self.fields
            .insert("timestamp".to_owned(), Value::String(iso8601.into()));
        self
    }

    pub fn footer(mut self, text: impl Into<String>, icon_url: Option<String>) -> Self {
        let mut footer = Map::new();
        footer.insert("text".to_owned(), Value::String(text.into()));
        if let Some(icon) = icon_url {
            footer.insert("icon_url".to_owned(), Value::String(icon));
        }
        self.fields
            .insert("footer".to_owned(), Value::Object(footer));
        self
    }

    pub fn author(
        mut self,
        name: impl Into<String>,
        url: Option<String>,
        icon_url: Option<String>,
    ) -> Self {
        let mut author = Map::new();
        author.insert("name".to_owned(), Value::String(name.into()));
        if let Some(u) = url {
            author.insert("url".to_owned(), Value::String(u));
        }
        if let Some(icon) = icon_url {
            author.insert("icon_url".to_owned(), Value::String(icon));
        }
        self.fields
            .insert("author".to_owned(), Value::Object(author));
        self
    }

    pub fn thumbnail(mut self, url: impl Into<String>) -> Self {
        self.fields
            .insert("thumbnail".to_owned(), json!({ "url": url.into() }));
        self
    }

    pub fn image(mut self, url: impl Into<String>) -> Self {
        self.fields
            .insert("image".to_owned(), json!({ "url": url.into() }));
        self
    }

    pub fn field(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
        inline: bool,
    ) -> Self {
        self.embed_fields.push(json!({
            "name": name.into(),
            "value": value.into(),
            "inline": inline,
        }));
        self
    }

    pub fn build(mut self) -> Value {
        if !self.embed_fields.is_empty() {
            self.fields
                .insert("fields".to_owned(), Value::Array(self.embed_fields));
        }
        Value::Object(self.fields)
    }
}

/// Discord Button component visual styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary = 1,
    Secondary = 2,
    Success = 3,
    Danger = 4,
    Link = 5,
}

/// Fluent builder for Discord Button components (`type: 2`).
#[derive(Debug, Clone)]
pub struct ButtonBuilder {
    style: ButtonStyle,
    label: Option<String>,
    custom_id: Option<String>,
    url: Option<String>,
    emoji: Option<Value>,
    disabled: Option<bool>,
}

impl ButtonBuilder {
    pub fn primary(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::interactive(ButtonStyle::Primary, custom_id, label)
    }

    pub fn secondary(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::interactive(ButtonStyle::Secondary, custom_id, label)
    }

    pub fn success(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::interactive(ButtonStyle::Success, custom_id, label)
    }

    pub fn danger(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::interactive(ButtonStyle::Danger, custom_id, label)
    }

    pub fn link(url: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            style: ButtonStyle::Link,
            label: Some(label.into()),
            custom_id: None,
            url: Some(url.into()),
            emoji: None,
            disabled: None,
        }
    }

    fn interactive(
        style: ButtonStyle,
        custom_id: impl Into<String>,
        label: impl Into<String>,
    ) -> Self {
        Self {
            style,
            label: Some(label.into()),
            custom_id: Some(custom_id.into()),
            url: None,
            emoji: None,
            disabled: None,
        }
    }

    pub fn emoji_unicode(mut self, emoji: impl Into<String>) -> Self {
        self.emoji = Some(json!({ "name": emoji.into() }));
        self
    }

    pub fn emoji_custom(mut self, id: Snowflake, name: impl Into<String>, animated: bool) -> Self {
        self.emoji = Some(json!({
            "id": id,
            "name": name.into(),
            "animated": animated,
        }));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Some(disabled);
        self
    }

    pub fn build(self) -> Value {
        let mut obj = Map::new();
        obj.insert("type".to_owned(), json!(2));
        obj.insert("style".to_owned(), json!(self.style as u8));
        if let Some(label) = self.label {
            obj.insert("label".to_owned(), Value::String(label));
        }
        if let Some(custom_id) = self.custom_id {
            obj.insert("custom_id".to_owned(), Value::String(custom_id));
        }
        if let Some(url) = self.url {
            obj.insert("url".to_owned(), Value::String(url));
        }
        if let Some(emoji) = self.emoji {
            obj.insert("emoji".to_owned(), emoji);
        }
        if let Some(disabled) = self.disabled {
            obj.insert("disabled".to_owned(), Value::Bool(disabled));
        }
        Value::Object(obj)
    }
}

/// Option entry inside a Discord String Select Menu (`type: 3`).
#[derive(Debug, Clone)]
pub struct SelectOption {
    label: String,
    value: String,
    description: Option<String>,
    emoji: Option<Value>,
    default: Option<bool>,
}

impl SelectOption {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            description: None,
            emoji: None,
            default: None,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn emoji_unicode(mut self, emoji: impl Into<String>) -> Self {
        self.emoji = Some(json!({ "name": emoji.into() }));
        self
    }

    pub fn default_selected(mut self, selected: bool) -> Self {
        self.default = Some(selected);
        self
    }

    pub fn build(self) -> Value {
        let mut obj = Map::new();
        obj.insert("label".to_owned(), Value::String(self.label));
        obj.insert("value".to_owned(), Value::String(self.value));
        if let Some(desc) = self.description {
            obj.insert("description".to_owned(), Value::String(desc));
        }
        if let Some(emoji) = self.emoji {
            obj.insert("emoji".to_owned(), emoji);
        }
        if let Some(default) = self.default {
            obj.insert("default".to_owned(), Value::Bool(default));
        }
        Value::Object(obj)
    }
}

/// Fluent builder for Discord Select Menu components (String/User/Role/Mentionable/Channel).
#[derive(Debug, Clone)]
pub struct SelectMenuBuilder {
    component_type: u8,
    custom_id: String,
    options: Vec<Value>,
    placeholder: Option<String>,
    min_values: Option<u8>,
    max_values: Option<u8>,
    disabled: Option<bool>,
}

impl SelectMenuBuilder {
    pub fn string(custom_id: impl Into<String>) -> Self {
        Self::new(3, custom_id)
    }

    pub fn user(custom_id: impl Into<String>) -> Self {
        Self::new(5, custom_id)
    }

    pub fn role(custom_id: impl Into<String>) -> Self {
        Self::new(6, custom_id)
    }

    pub fn mentionable(custom_id: impl Into<String>) -> Self {
        Self::new(7, custom_id)
    }

    pub fn channel(custom_id: impl Into<String>) -> Self {
        Self::new(8, custom_id)
    }

    fn new(component_type: u8, custom_id: impl Into<String>) -> Self {
        Self {
            component_type,
            custom_id: custom_id.into(),
            options: Vec::new(),
            placeholder: None,
            min_values: None,
            max_values: None,
            disabled: None,
        }
    }

    pub fn option(mut self, opt: SelectOption) -> Self {
        self.options.push(opt.build());
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn min_values(mut self, min: u8) -> Self {
        self.min_values = Some(min);
        self
    }

    pub fn max_values(mut self, max: u8) -> Self {
        self.max_values = Some(max);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Some(disabled);
        self
    }

    pub fn build(self) -> Value {
        let mut obj = Map::new();
        obj.insert("type".to_owned(), json!(self.component_type));
        obj.insert("custom_id".to_owned(), Value::String(self.custom_id));
        if !self.options.is_empty() {
            obj.insert("options".to_owned(), Value::Array(self.options));
        }
        if let Some(p) = self.placeholder {
            obj.insert("placeholder".to_owned(), Value::String(p));
        }
        if let Some(min) = self.min_values {
            obj.insert("min_values".to_owned(), json!(min));
        }
        if let Some(max) = self.max_values {
            obj.insert("max_values".to_owned(), json!(max));
        }
        if let Some(d) = self.disabled {
            obj.insert("disabled".to_owned(), Value::Bool(d));
        }
        Value::Object(obj)
    }
}

/// Fluent builder for Discord Action Row containers (`type: 1`).
#[derive(Debug, Clone, Default)]
pub struct ActionRowBuilder {
    components: Vec<Value>,
}

impl ActionRowBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn button(mut self, button: ButtonBuilder) -> Self {
        self.components.push(button.build());
        self
    }

    pub fn select_menu(mut self, select: SelectMenuBuilder) -> Self {
        self.components.push(select.build());
        self
    }

    pub fn raw_component(mut self, component: Value) -> Self {
        self.components.push(component);
        self
    }

    pub fn build(self) -> Value {
        json!({
            "type": 1,
            "components": self.components,
        })
    }
}
