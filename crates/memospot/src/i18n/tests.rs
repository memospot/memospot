use crate::i18n::resolve_supported_locale;
use i18n_embed::unic_langid::LanguageIdentifier;

fn lang(value: &str) -> LanguageIdentifier {
    value.parse().expect("test locale should be valid")
}

fn available_locales() -> Vec<LanguageIdentifier> {
    vec![
        lang("en"),
        lang("es"),
        lang("de-DE"),
        lang("fr-FR"),
        lang("ja-JP"),
        lang("pt-BR"),
        lang("ru-RU"),
        lang("zh-Hans"),
        lang("zh-Hant"),
    ]
}

#[test]
fn resolve_supported_locale_normalizes_underscore_tags() {
    // GIVEN an underscore-form locale tag
    // WHEN resolved THEN it matches the hyphenated available locale
    let available = available_locales();
    let resolved = resolve_supported_locale("pt_BR", &available);

    assert_eq!(resolved, Some(lang("pt-BR")));
}

#[test]
fn resolve_supported_locale_maps_zh_hk_to_zh_hant() {
    // GIVEN zh-HK with no exact available match
    // WHEN resolved THEN it maps to the Traditional Chinese locale
    let available = available_locales();
    let resolved = resolve_supported_locale("zh-HK", &available);

    assert_eq!(resolved, Some(lang("zh-Hant")));
}

#[test]
fn resolve_supported_locale_falls_back_to_same_language_family() {
    // GIVEN a regional variant with only its base language available
    // WHEN resolved THEN the same-language locale wins, and a
    // language with no available match resolves to None
    let available = available_locales();
    let resolved = resolve_supported_locale("es-MX", &available);

    assert_eq!(resolved, Some(lang("es")));

    // AND a valid tag with no available match resolves to None, so
    // locale selection falls back to the system locales instead of
    // picking an arbitrary available language
    assert_eq!(resolve_supported_locale("it-IT", &available), None);
}
