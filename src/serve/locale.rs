//! One vocabulary for AFUI's sessions document and its runtime controls.
use std::collections::BTreeMap;

/// The language an AFUI-owned control is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Language {
    English,
    Simplified,
    Traditional,
}

impl Language {
    fn pick(
        self,
        english: &'static str,
        simplified: &'static str,
        traditional: &'static str,
    ) -> &'static str {
        match self {
            Self::English => english,
            Self::Simplified => simplified,
            Self::Traditional => traditional,
        }
    }

    /// The `lang` attribute of a document written in this language.
    pub(super) fn tag(self) -> &'static str {
        self.pick("en", "zh-CN", "zh-Hant")
    }
}

pub(super) fn words(language: Language) -> BTreeMap<&'static str, &'static str> {
    [
        ("back", language.pick("Back", "返回", "返回")),
        ("size", language.pick("Card size", "卡片高度", "卡片高度")),
        ("renew", language.pick("Keep open", "保持打开", "保持開啟")),
        ("reopen", language.pick("Reopen", "重新打开", "重新開啟")),
        ("fold", language.pick("Fold", "折叠", "摺疊")),
        ("unfold", language.pick("Unfold", "展开", "展開")),
        ("drop", language.pick("Hide", "隐藏", "隱藏")),
        (
            "end",
            language.pick("End session", "结束会话", "結束工作階段"),
        ),
        (
            "slot_heading",
            language.pick("Open interfaces", "已打开的界面", "已開啟的介面"),
        ),
        (
            "empty",
            language.pick(
                "Nothing is open.",
                "当前没有打开的界面。",
                "目前沒有開啟的介面。",
            ),
        ),
        (
            "open",
            language.pick("Open in a new tab", "在新标签页打开", "在新分頁開啟"),
        ),
        (
            "more",
            language.pick("More actions", "更多操作", "更多操作"),
        ),
        ("open_count", language.pick("open", "个界面", "個介面")),
        (
            "connecting",
            language.pick("connecting", "正在连接", "正在連線"),
        ),
        ("live", language.pick("live", "已连接", "已連線")),
        (
            "unavailable",
            language.pick("not answering", "连接无响应", "連線無回應"),
        ),
        ("expired", language.pick("expired", "已过期", "已過期")),
        ("short", language.pick("Short card", "矮卡片", "矮卡片")),
        ("tall", language.pick("Tall card", "高卡片", "高卡片")),
        ("full", language.pick("Full card", "全高卡片", "全高卡片")),
        (
            "open_page",
            language.pick(
                "Open {label} in its own page",
                "在单独页面打开 {label}",
                "在獨立頁面開啟 {label}",
            ),
        ),
        (
            "view_warning",
            language.pick(
                "This view stops in {time} unless you keep it open.",
                "此视图将在 {time} 后停止，请选择保持打开。",
                "此檢視將在 {time} 後停止，請選擇保持開啟。",
            ),
        ),
        (
            "view_expired",
            language.pick(
                "This view is unattended. Reopen to view the running session.",
                "此视图已无人值守。重新打开可查看仍在运行的会话。",
                "此檢視已無人看管。重新開啟即可查看仍在執行的工作階段。",
            ),
        ),
        (
            "page_warning",
            language.pick(
                "This page becomes unattended in {time} unless you keep it open.",
                "此页面将在 {time} 后进入无人值守状态，请选择保持打开。",
                "此頁面將在 {time} 後進入無人看管狀態，請選擇保持開啟。",
            ),
        ),
        (
            "page_unattended",
            language.pick(
                "This page is unattended. Reopen each session you want to view.",
                "此页面已无人值守。请逐一重新打开需要查看的会话。",
                "此頁面已無人看管。請逐一重新開啟需要查看的工作階段。",
            ),
        ),
        (
            "keeping",
            language.pick("Keeping open…", "正在保持打开…", "正在保持開啟…"),
        ),
        (
            "kept",
            language.pick("Kept open", "已保持打开", "已保持開啟"),
        ),
        (
            "keep_failed",
            language.pick(
                "Couldn’t keep this open. Try again.",
                "无法保持打开，请重试。",
                "無法保持開啟，請再試一次。",
            ),
        ),
        (
            "reopening",
            language.pick("Reopening…", "正在重新打开…", "正在重新開啟…"),
        ),
        (
            "reopen_failed",
            language.pick(
                "Couldn’t reopen. Try again.",
                "无法重新打开，请重试。",
                "無法重新開啟，請再試一次。",
            ),
        ),
        (
            "reopened",
            language.pick("Reopened", "已重新打开", "已重新開啟"),
        ),
        (
            "ending",
            language.pick("Ending session…", "正在结束会话…", "正在結束工作階段…"),
        ),
        (
            "end_failed",
            language.pick(
                "Couldn’t end the session. Try again.",
                "无法结束会话，请重试。",
                "無法結束工作階段，請再試一次。",
            ),
        ),
        (
            "ended",
            language.pick("End requested", "已请求结束", "已要求結束"),
        ),
        (
            "page_expired",
            language.pick(
                "This link expired. This delivery has ended.",
                "此链接已过期，本次交付已结束。",
                "此連結已過期，本次交付已結束。",
            ),
        ),
    ]
    .into_iter()
    .collect()
}

/// Select the first supported, non-excluded language in the preference list.
/// Unsupported preferences fall through to English.
pub(super) fn language(header: Option<&str>) -> Language {
    let mut preferences: Vec<_> = header
        .unwrap_or_default()
        .split(',')
        .filter_map(|part| {
            let mut pieces = part.trim().split(';');
            let language = pieces.next()?.trim().to_ascii_lowercase();
            // The weight's name is case-insensitive: `Q=0` excludes as much
            // as `q=0` does.
            let quality = pieces
                .find_map(|value| {
                    let value = value.trim();
                    value
                        .get(..2)
                        .filter(|name| name.eq_ignore_ascii_case("q="))
                        .map(|_| &value[2..])
                })
                .map_or(1.0, |value| value.trim().parse::<f32>().unwrap_or(0.0));
            (quality > 0.0).then_some((language, quality))
        })
        .collect();
    preferences.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (language, _) in preferences {
        if language == "zh" || language.starts_with("zh-") {
            return if traditional(&language) {
                Language::Traditional
            } else {
                Language::Simplified
            };
        }
        if language == "en" || language.starts_with("en-") || language == "*" {
            return Language::English;
        }
    }
    Language::English
}

/// Whether a Chinese tag names the traditional script: an explicit `hant`
/// subtag, or a region that writes it by default. An explicit `hans` wins over
/// the region (`zh-Hans-HK` is simplified).
fn traditional(tag: &str) -> bool {
    let subtags: Vec<_> = tag.split('-').skip(1).collect();
    if subtags.contains(&"hant") {
        return true;
    }
    !subtags.contains(&"hans") && subtags.iter().any(|part| ["tw", "hk", "mo"].contains(part))
}

#[cfg(test)]
mod tests {
    use super::{Language, language};

    const EN: Language = Language::English;
    const SC: Language = Language::Simplified;
    const TC: Language = Language::Traditional;

    #[test]
    fn the_most_preferred_supported_language_wins() {
        assert_eq!(language(Some("zh-CN,zh;q=0.9,en;q=0.8")), SC);
        assert_eq!(language(Some("en;q=0.5, zh-TW;q=0.9")), TC);
        assert_eq!(language(Some("en-US,zh;q=0.5")), EN);
        assert_eq!(language(Some("fr, de")), EN);
        assert_eq!(language(None), EN);
    }

    #[test]
    fn a_zero_weight_excludes_whatever_case_it_is_written_in() {
        assert_eq!(language(Some("zh;q=0")), EN);
        assert_eq!(language(Some("zh;Q=0")), EN);
        assert_eq!(language(Some("en;Q=0.1, zh;Q=0.9")), SC);
    }

    #[test]
    fn traditional_follows_script_or_region() {
        for tag in [
            "zh-TW",
            "zh-HK",
            "zh-MO",
            "zh-Hant",
            "zh-Hant-TW",
            "ZH-hant-cn",
            "zh-Hant-HK",
        ] {
            assert_eq!(language(Some(tag)), TC, "{tag}");
        }
        for tag in [
            "zh",
            "zh-CN",
            "zh-SG",
            "zh-Hans",
            "zh-Hans-CN",
            "zh-Hans-HK",
            "zh-Hans-TW",
        ] {
            assert_eq!(language(Some(tag)), SC, "{tag}");
        }
    }

    #[test]
    fn the_html_lang_names_the_script() {
        assert_eq!(EN.tag(), "en");
        assert_eq!(SC.tag(), "zh-CN");
        assert_eq!(TC.tag(), "zh-Hant");
    }
}
