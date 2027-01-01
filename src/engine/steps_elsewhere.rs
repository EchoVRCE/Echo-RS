//! Steps only a player's own game can do: about its screen, sound, menus, input devices and the account signed in on it.
//! A script that uses them runs here all the same; they do nothing, and the log names them when the map is read. (See
//! `scripts` for how these files work.)
//!
//! Also steps about a gun, a magazine or a bullet: those belong to `gear`, and no object a script can name here is one.

use echo_script::{HostStep, Value, symbol};

use super::*;

type Names = &'static [&'static str];

/// For questions after an object of a menu. Not "nobody": steps take that for the script's own object.
pub const NO_OBJECT: Value = Value::Symbol(symbol("object that only players' games have"));
pub const NO_NAME: Value = Value::Symbol(Event::NOBODY);

pub fn steps() -> Vec<HostStep<Session>> {
    let acts = ACTS.iter().chain(steps_left_out::ACTS);
    let mut steps: Vec<HostStep<Session>> = acts.map(|step| HostStep::not_here(step, "", &[], Value::None)).collect();
    for (rows, answer) in [(NOTHING, Value::None), (NAMES, NO_NAME), (OBJECTS, NO_OBJECT)] {
        steps.extend(rows.iter().flat_map(|(step, outputs, inputs)| outputs.iter().map(move |o| HostStep::not_here(step, o, inputs, answer))));
    }
    for (rows, answer) in [(steps_left_out::NOTHING, Value::None), (steps_left_out::NAMES, NO_NAME)] {
        steps.extend(rows.iter().flat_map(|(step, outputs)| outputs.iter().map(move |o| HostStep::not_here(step, o, &[], answer))));
    }
    steps.extend(FIXED.iter().flat_map(|(step, outputs, inputs, answer)| outputs.iter().map(move |o| HostStep::not_here(step, o, inputs, *answer))));
    steps.extend(LOBBY_STATES.iter().map(|(name, state)| HostStep::not_here("R15NetLobbyStatusesExpression", name, &[], Value::Int(*state))));
    // The game hands on the first value of the event that began the thread.
    steps.extend(OF_THE_EVENT.iter().map(|step| HostStep::ask(step, "output", &[], |_, c| Value::Symbol(c.sender))));
    steps
}

const OF_THE_EVENT: Names = &["R15NetIAPIdExpression", "R15UIPage2ElementDelegateStateExpression", "UIBehaviorElementNameExpression"];

const ACTS: Names = &[
    "R15NetApplyLoadoutToActorNode",
    "R15NetBulletDestroyNode",
    "R15NetDestroyMagazineNode",
    "R15NetDocumentMarkAsReadNode",
    "R15NetFindMatchNode",
    "R15NetGunFinalizeDisconnectNode",
    "R15NetGunSetAttachNode",
    "R15NetGunSetSpreadNode",
    "R15NetIntegratedGunFireNode",
    "R15NetMagazineSetStateNode",
    "R15NetOpenSocialGroupLinkNode",
    "R15NetSaveLoadoutNode",
    "R15NetSetEarlyQuitWarningShownNode",
    "R15NetSetEnemyTeamMutedNode",
    "R15NetSetGameStatsNode",
    "R15NetSetLoadoutNumberNode",
];

/// Step, outputs, inputs. The answer is no, 0 or an empty text.
const NOTHING: &[(&str, Names, Names)] = &[
    ("CanvasElementAttributesExpression", &["canvasposition.y", "position.x", "position.y", "prefsize.y", "size.x", "size.y"], &["actor", "component", "element"]),
    ("CanvasUIExpression", &["resolutionheight", "resolutionwidth", "scale"], &["actor", "component", "elementname"]),
    ("CheckPermissionExpression", &["microphone"], &[]),
    ("CurrentFSFXSettingsExpression", &["bloom", "tint"], &[]),
    ("InstanceModelColorExpression", &["output.x", "output.y", "output.z", "output.w"], PART),
    ("KEYBOARDINPUTEXPRESSION", &["output"], INPUT_DEVICE),
    ("MCINPUTEXPRESSION", &["output"], INPUT_DEVICE),
    ("R15CustomizationSFXProgressBehaviorExpression", &["isplaying"], BEHAVIOR),
    ("R15EquipmentUIExpression", &["item", "type"], EQUIPMENT),
    ("R15GameExpression", &["usemppause", "vrenabled"], &[]),
    ("R15HasInputFocusExpression", &["output"], &[]),
    ("R15HeadsetConnectedExpression", &["output"], &[]),
    ("R15HeadsetMountedExpression", &["output"], &[]),
    ("R15HeraldryEmissiveExpression", &["secondarycolor.x", "secondarycolor.y", "secondarycolor.z", "secondarycolor.w"], PART),
    // How far a player has pulled a lever or a slider. His hands write it, in his own game.
    ("R15InteractOutputExpression", &["output"], PART),
    ("R15ItemPreviewBehaviorExpression", &["valid"], BEHAVIOR),
    ("R15MenuRayLengthExpression", &["output"], &[]),
    ("R15NetArenaProfileStatIntExpression", &["exists"], STAT),
    ("R15NetArenaaiProfileStatIntExpression", &["exists"], STAT),
    ("R15NetBattlePassExpression", &["offseason", "pricepremium", "seasonnumber", "title", "valid"], &[]),
    ("R15NetBattlePassStatsExpression", &["premiumunlocked", "tier"], &["userid"]),
    ("R15NetBattlePassTierExpression", &["isfree"], &["tieridx"]),
    ("R15NetBattlePassTierFromItemIdExpression", &["valid"], &["itemid"]),
    ("R15NetBulletDamageExpression", &["output"], PART),
    ("R15NetClientProfileFlagExpression", &["exists"], &["defval", "key", "which", "xplatformid"]),
    ("R15NetCombatProfileStatIntExpression", &["exists"], STAT),
    ("R15NetCombatPurchaseExpression", &["purchased"], &["id"]),
    ("R15NetEarlyQuitFeatureFlagExpression", &["output"], &["index"]),
    ("R15NetErrorMessageExpression", &["line1"], &[]),
    ("R15NetFriendExpression", &["invitable", "name", "xplatformid"], &["index"]),
    ("R15NetFriendsExpression", &["n"], &[]),
    ("R15NetGhostLODExpression", &["ghosted", "inbubble", "inpersonalspace", "insharedspace"], PART),
    ("R15NetGunLocalOwnerExpression", &["output"], PART),
    ("R15NetHasNewUnlocksExpression", &["hasnewunlocks"], &[]),
    ("R15NetIsFriendExpression", &["output"], &["xplatformid"]),
    ("R15NetIsGhostExpression", &["output"], PART),
    ("R15NetIsItemActuallyUnlockedExpression", &["unlocked"], &["name"]),
    ("R15NetIsItemUnlockedExpression", &["unlocked"], &["name"]),
    ("R15NetIsPartyMemberExpression", &["output"], &["xplatformid"]),
    ("R15NetIsProductExpression", &["output"], &["id"]),
    ("R15NetLocalPlayerTierRewardExpression", &["xp"], &[]),
    ("R15NetMatchmakingStatsExpression", &["matchtimeaverageseconds"], &[]),
    ("R15NetMaxLevelExpression", &["maxlevel"], &[]),
    ("R15NetPartyInviteCountExpression", &["output"], &[]),
    ("R15NetPartyMemberExpression", &["islocal", "name", "xplatformid"], &["index"]),
    ("R15NetProfileStatIntExpression", &["exists"], STAT),
    ("R15NetProfileStatRealExpression", &["exists"], STAT),
    ("R15NetRewardItemExpression", &["assignmentstr", "displayname", "equippable", "raritystr", "typestr", "valid"], &["itemid"]),
    ("R15NetRewardsExpression", &["matchcomplete", "mvp", "win"], &[]),
    ("R15NetRichPresenceExpression", &["hasgrouppresence", "hasgrouppresencev2"], &[]),
    ("R15NetServerProfileExpression", &["received"], &["which", "xplatformid"]),
    ("R15NetSpectatorCameraSystemExpression", &["enabled"], &[]),
    ("R15NetStoreExpression", &["entrynumber", "featuredentrynumber", "hasfeatured", "valid"], &["actor"]),
    (
        "R15NetStoreSlotExpression",
        &["bundleallowindividualpurchases", "bundlename", "discount", "hasbundle", "price", "uniqueslot", "valid"],
        &["featured", "slotidx"],
    ),
    ("R15NetStoreSlotItemExpression", &["normalprice", "valid"], &["featured", "rewardidx", "slotidx"]),
    ("R15NetVoipBroadcasterExpression", &["playing", "recording"], &["actor"]),
    ("R15NetVoipIsUserMutedByPlayerExpression", &["output"], &["xplatformid"]),
    ("R15NetXPToNextExpression", &["xptonext"], &["level"]),
    ("R15Page2ElementEnabledExpression", &["output"], PART),
    ("R15TextEntryExpression", &["txt"], &["actor", "behavior", "component", "element"]),
    ("R15TouchConnectedExpression", &["output"], &["index"]),
    ("R15TriggerExpression", &["active", "triggerhand"], PART),
    ("R15TrackerCountExpression", &["connected", "total"], &[]),
    ("R15UIPage2EnabledExpression", &["output"], PART),
    ("R15UIPageEnabledExpression", &["output"], PART),
    ("R15UISettingsPageCountExpression", &["output"], PART),
    ("R15UISettingsPageExpression", &["name", "settingcount"], &["actor", "component", "pageidx"]),
    ("ScrollableElementIndexExpression", &["output"], BEHAVIOR),
    ("ScrollablePageExpression", &["currentpage"], BEHAVIOR),
    ("SettingsUIFlagSettingExpression", &["val"], &["actor", "component", "pidx", "sidx"]),
    ("SettingsUITextEntryExpression", &["output"], &["actor", "component", "pidx", "sidx"]),
];

/// The answer is the game's "no name".
const NAMES: &[(&str, Names, Names)] = &[
    ("R15CustomizationElementItemExpression", &["item"], BEHAVIOR),
    ("R15EquipmentUIExpression", &["item_sym", "type_sym"], EQUIPMENT),
    ("R15ItemPreviewBehaviorExpression", &["item"], BEHAVIOR),
    ("R15NetBattlePassExpression", &["seasonnumbersym"], &[]),
    ("R15NetEquippedItemExpression", &["item"], &["itemslot", "loadoutinstance"]),
    ("R15NetRewardItemExpression", &["assignmentcategory", "assignmentsubcategory", "id", "rarity", "type"], &["itemid"]),
    ("R15NetStoreSlotItemExpression", &["rewardid"], &["featured", "rewardidx", "slotidx"]),
    ("R15Page2ElementIdentifierExpression", &["output"], PART),
    ("R15StoreItemBehaviorExpression", &["overriddenitem"], BEHAVIOR),
    ("R15UISettingsPageExpression", &["namesym"], &["actor", "component", "pageidx"]),
];

/// What the game's own server answers without a player, a party, a shop or a menu of its own, where it isn't no or 0.
const FIXED: &[(&str, Names, Names, Value)] = &[
    ("R15EquipmentUIExpression", &["item_index", "num_types", "total_num", "type_index"], EQUIPMENT, Value::Int(-1)),
    ("R15GameSettingsExpression", &["hud", "yaw"], &[], Value::Flag(true)),
    ("R15GameSettingsExpression", &["voipmode"], &[], Value::Int(1)),
    ("R15GameSettingsExpression", &["announcer", "music", "sfx", "voip"], &[], Value::Int(10)),
    ("R15GameSettingsExpression", &["dynamicmusicmode", "personalspacemode"], &[], Value::Int(2)),
    ("R15GameSettingsExpression", &["smoothrotationspeed"], &[], Value::Real(5.0)),
    ("R15GameSettingsExpression", &["personalbubbleradius"], &[], Value::Real(2.0)),
    ("R15MenuPlayerExpression", &["lhandori", "rhandori"], &[], Value::Vector([0.0, 0.0, 0.0, 1.0])),
    ("R15MenuPlayerExpression", &["lhandori.w", "rhandori.w"], &[], Value::Real(1.0)),
    ("R15NetBattlePassTierExpression", &["numrewards", "xpamount", "xpamounttotal"], &["tieridx"], Value::Int(-1)),
    ("R15NetBattlePassTierFromItemIdExpression", &["tier"], &["itemid"], Value::Int(-1)),
    ("R15NetCurrencyExpression", &["balance"], &[], Value::Int(-1)),
    ("R15NetCurrentDestinationExpression", &["index"], &[], Value::Int(-1)),
    ("R15NetIsFriendExpression", &["index"], &["xplatformid"], Value::Int(-1)),
    ("R15NetIsPartyMemberExpression", &["index"], &["xplatformid"], Value::Int(-1)),
    ("R15NetIsProductExpression", &["index"], &["id"], Value::Int(-1)),
    ("R15NetItemUnlockLevelExpression", &["arenalevel", "combatlevel", "level"], &["item"], Value::Int(-1)),
    ("R15NetMatchmakerQueueExpression", &["estimatedwaittime", "position"], &[], Value::Int(-1)),
    ("R15NetPartyLobbyExpression", &["team"], &[], Value::Int(steps_players::NONE)),
    // No party member forbids it.
    ("R15NetPartyPermissionsExpression", &["combat", "pub"], &[], Value::Flag(true)),
    ("R15NetSpectatorCameraSystemExpression", &["selectedteamid", "selectedteamslot"], &[], Value::Int(steps_players::NONE)),
    ("R15NetStoreSlotExpression", &["numrewards"], &["featured", "slotidx"], Value::Int(-1)),
];

/// The game's numbers for the states of a lobby. The one a match is in stands in `steps_players`.
const LOBBY_STATES: &[(&str, i32)] = &[
    ("uninitialized", -1),
    ("idle", 0),
    ("menu", 1),
    ("registering", 2),
    ("creating", 4),
    ("finding", 5),
    ("joining", 6),
    ("lobbyjoinqueued", 7),
    ("joininglobby", 8),
    ("joined", 9),
    ("starting", 10),
    ("completed", 12),
    ("terminated", 13),
    ("creationfailed", 15),
    ("connectionfailed", 16),
    ("needsupdate", 17),
    ("joinerrorinternal", 18),
    ("joinerrorbadrequest", 19),
    ("joinerrortimeout", 20),
    ("joinerrorlobbyinvalid", 21),
    ("joinerrorlobbyincompatible", 22),
    ("joinerrorlobbylocked", 24),
    ("joinerrorlobbyfull", 25),
    ("joinerrormissingentitlement", 26),
    ("joinerrorpartychange", 27),
    ("kicked", 29),
    ("idledout", 30),
    ("timedout", 31),
    ("disconnected", 32),
];

const OBJECTS: &[(&str, Names, Names)] = &[
    ("R15Layout2buttonFindUIActorExpression", &["output"], LAYOUT),
    ("R15Layout2fingerbuttonspreadFindUIActorExpression", &["output"], LAYOUT),
    ("R15Layout2palmbuttonspreadFindUIActorExpression", &["output"], LAYOUT),
    ("R15Layout3buttonFindUIActorExpression", &["output"], LAYOUT),
    ("R15LayoutFindUIActorExpression", &["output"], LAYOUT),
    ("R15LayoutSinglepalmbuttonFindUIActorExpression", &["output"], LAYOUT),
    ("R15LayoutStacked2widebuttonFindUIActorExpression", &["output"], LAYOUT),
];

const BEHAVIOR: Names = &["actor", "behaviorname", "component", "element"];
const EQUIPMENT: Names = &["index_lookup", "item_in", "item_index_in", "type_in", "type_index_in"];
const INPUT_DEVICE: Names = &["actor", "component", "deviceidx", "inputdevice", "inputname"];
const LAYOUT: Names = &["actor", "alias", "component"];
const PART: Names = &["actor", "component"];
const STAT: Names = &["defval", "group", "key", "xplatformid"];

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;

    /// Guards three things: such a step takes any input, the script goes on after it, and an object of a menu is never
    /// the script's own.
    #[test]
    fn steps_of_a_players_game_do_nothing_here() {
        let mut s = match_with(&[(0, 0)]);
        run(&mut s, "R15NetFindMatchNode", r#"{"settings.teams.0": {"i": 3}}"#);
        let layout = r#"{"alias": {"s": "00000000000000aa"}, "an input nobody listed": {"i": 3}}"#;
        let got = answers(&mut s, &[("R15LayoutFindUIActorExpression", "output", layout), ("R15NetFriendsExpression", "n", "{}")]);
        assert_eq!(got[1].int(), 0);
        assert!(!steps_objects::is_nobody(NO_OBJECT.symbol()));
    }
}
