//! Client-side VIEW_CHANNEL check (roles + overwrites), like the official client.
//! User-account READY lists every channel; this hides the ones you can't open.

use super::models::{Channel, Guild};

pub const ADMINISTRATOR: u64 = 1 << 3;
pub const VIEW_CHANNEL: u64 = 1 << 10;
const ALL: u64 = u64::MAX;

fn base(guild: &Guild, me: &str) -> Option<u64> {
    let roles = guild.my_roles.as_ref()?;
    if guild.owner().as_deref() == Some(me) {
        return Some(ALL);
    }
    let mut p = guild.roles.iter().find(|r| r.id == guild.id).map(|r| r.permissions).unwrap_or(0);
    for r in &guild.roles {
        if roles.contains(&r.id) {
            p |= r.permissions;
        }
    }
    Some(if p & ADMINISTRATOR != 0 { ALL } else { p })
}

pub fn channel_permissions(guild: &Guild, me: &str, ch: &Channel) -> Option<u64> {
    let b = base(guild, me)?;
    if b == ALL {
        return Some(ALL);
    }
    let mut p = b;
    let roles = guild.my_roles.clone().unwrap_or_default();
    if let Some(o) = ch.permission_overwrites.iter().find(|o| o.id == guild.id) {
        p = (p & !o.deny) | o.allow;
    }
    let (mut allow, mut deny) = (0, 0);
    for o in ch.permission_overwrites.iter().filter(|o| o.kind == 0 && roles.contains(&o.id)) {
        allow |= o.allow;
        deny |= o.deny;
    }
    p = (p & !deny) | allow;
    if let Some(o) = ch.permission_overwrites.iter().find(|o| o.kind == 1 && o.id == me) {
        p = (p & !o.deny) | o.allow;
    }
    Some(p)
}

pub fn can_view(guild: Option<&Guild>, me: &str, ch: &Channel) -> bool {
    match guild {
        None => true,
        Some(_) if ch.is_dm() => true,
        Some(g) => channel_permissions(g, me, ch).is_none_or(|p| p & VIEW_CHANNEL != 0),
    }
}

/// Hide channels you can't view (threads follow their parent); drop empty categories.
pub fn visible(guild: Option<&Guild>, me: &str, chans: Vec<Channel>) -> Vec<Channel> {
    let lookup = chans.clone();
    let ok = |c: &Channel| {
        if c.is_thread() {
            lookup.iter().find(|p| Some(p.id.as_str()) == c.parent_id.as_deref()).is_some_and(|p| can_view(guild, me, p))
        } else {
            can_view(guild, me, c)
        }
    };
    let shown: Vec<Channel> = chans.into_iter().filter(|c| c.is_category() || ok(c)).collect();
    let parents: Vec<String> = shown.iter().filter(|c| !c.is_category()).filter_map(|c| c.parent_id.clone()).collect();
    shown.into_iter().filter(|c| !c.is_category() || parents.contains(&c.id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::{Overwrite, Role};

    fn guild(my: Option<Vec<&str>>, owner: &str) -> Guild {
        Guild {
            id: "G".into(),
            owner_id: Some(owner.into()),
            roles: vec![
                Role { id: "G".into(), permissions: VIEW_CHANNEL, ..Default::default() },
                Role { id: "R".into(), ..Default::default() },
                Role { id: "A".into(), permissions: ADMINISTRATOR, ..Default::default() },
            ],
            my_roles: my.map(|v| v.into_iter().map(String::from).collect()),
            ..Default::default()
        }
    }
    fn ch(id: &str, ows: Vec<Overwrite>) -> Channel {
        Channel { id: id.into(), kind: 0, guild_id: Some("G".into()), permission_overwrites: ows, ..Default::default() }
    }
    fn ow(id: &str, kind: u8, allow: u64, deny: u64) -> Overwrite {
        Overwrite { id: id.into(), kind, allow, deny }
    }

    #[test]
    fn visibility_rules() {
        let hidden = ch("1", vec![ow("G", 0, 0, VIEW_CHANNEL)]);
        let mods = ch("2", vec![ow("G", 0, 0, VIEW_CHANNEL), ow("R", 0, VIEW_CHANNEL, 0)]);
        let personal = ch("3", vec![ow("G", 0, 0, VIEW_CHANNEL), ow("U", 1, VIEW_CHANNEL, 0)]);
        assert!(!can_view(Some(&guild(Some(vec![]), "x")), "U", &hidden));
        assert!(can_view(Some(&guild(Some(vec!["R"]), "x")), "U", &mods));
        assert!(!can_view(Some(&guild(Some(vec![]), "x")), "U", &mods));
        assert!(can_view(Some(&guild(Some(vec![]), "x")), "U", &personal));
        assert!(can_view(Some(&guild(Some(vec!["A"]), "x")), "U", &hidden));
        assert!(can_view(Some(&guild(Some(vec![]), "U")), "U", &hidden));
        assert!(can_view(Some(&guild(None, "x")), "U", &hidden));
    }

    #[test]
    fn empty_categories_and_threads() {
        let g = guild(Some(vec![]), "x");
        let cat = Channel { id: "c".into(), kind: 4, ..Default::default() };
        let inside = Channel { parent_id: Some("c".into()), ..ch("i", vec![ow("G", 0, 0, VIEW_CHANNEL)]) };
        let thread = Channel { id: "t".into(), kind: 11, parent_id: Some("i".into()), ..Default::default() };
        let out = visible(Some(&g), "U", vec![cat, inside, thread, ch("gen", vec![])]);
        assert_eq!(out.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["gen"]);
    }
}
