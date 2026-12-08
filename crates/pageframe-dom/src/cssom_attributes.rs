use cssparser::ToCss as _;
use style::shared_lock::{Locked, SharedRwLockReadGuard};
use style::stylesheets::CssRule;
use style::stylesheets::container_rule::{ContainerCondition, ContainerRule};
use style::stylesheets::import_rule::{ImportLayer, ImportRule};
use style_traits::{CssStringWriter, ToCss};

pub(crate) type RuleAttributes = Vec<(&'static str, String)>;

pub(crate) fn css_rule_interface(rule: &CssRule) -> &'static str {
    match rule {
        CssRule::Style(_) => "CSSStyleRule",
        CssRule::Namespace(_) => "CSSNamespaceRule",
        CssRule::Import(_) => "CSSImportRule",
        CssRule::Media(_) => "CSSMediaRule",
        CssRule::CustomMedia(_) => "CSSCustomMediaRule",
        CssRule::Container(_) => "CSSContainerRule",
        CssRule::FontFace(_) => "CSSFontFaceRule",
        CssRule::FontFeatureValues(_) => "CSSFontFeatureValuesRule",
        CssRule::FontPaletteValues(_) => "CSSFontPaletteValuesRule",
        CssRule::CounterStyle(_) => "CSSCounterStyleRule",
        CssRule::Keyframes(_) => "CSSKeyframesRule",
        CssRule::Margin(_) => "CSSMarginRule",
        CssRule::Supports(_) => "CSSSupportsRule",
        CssRule::Page(_) => "CSSPageRule",
        CssRule::Property(_) => "CSSPropertyRule",
        CssRule::Document(_) => "CSSMozDocumentRule",
        CssRule::LayerBlock(_) => "CSSLayerBlockRule",
        CssRule::LayerStatement(_) => "CSSLayerStatementRule",
        CssRule::Scope(_) => "CSSScopeRule",
        CssRule::StartingStyle(_) => "CSSStartingStyleRule",
        CssRule::AppearanceBase(_) => "CSSAppearanceBaseRule",
        CssRule::PositionTry(_) => "CSSPositionTryRule",
        CssRule::NestedDeclarations(_) => "CSSNestedDeclarations",
        CssRule::ViewTransition(_) => "CSSViewTransitionRule",
    }
}

fn comma_separated<'a, T: ToCss + 'a>(items: impl IntoIterator<Item = &'a T>) -> String {
    let mut css = CssStringWriter::new();
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            css.push_str(", ");
        }
        let _ = item.to_css(&mut style_traits::CssWriter::new(&mut css));
    }
    css
}

fn import_attributes(rule: &Locked<ImportRule>, guard: &SharedRwLockReadGuard) -> RuleAttributes {
    let import_rule = rule.read_with(guard);
    let mut attrs = vec![
        ("href", import_rule.url.as_str().to_owned()),
        (
            "media",
            import_rule
                .stylesheet
                .media(guard)
                .map_or_default(ToCss::to_css_string),
        ),
    ];
    match &import_rule.layer {
        ImportLayer::None => {}
        ImportLayer::Anonymous => attrs.push(("layerName", String::new())),
        ImportLayer::Named(name) => attrs.push(("layerName", name.to_css_string())),
    }
    if let Some(supports) = &import_rule.supports {
        attrs.push(("supportsText", supports.condition.to_css_string()));
    }
    attrs
}

fn container_attributes(rule: &ContainerRule) -> RuleAttributes {
    let first = rule.conditions.0.first();
    let name = first
        .map(ContainerCondition::name)
        .filter(|name| !name.is_none())
        .map_or_default(ToCss::to_css_string);
    let query = first
        .and_then(ContainerCondition::query_condition)
        .map_or_default(ToCss::to_css_string);
    vec![
        ("conditionText", rule.conditions.to_css_string()),
        ("containerName", name),
        ("containerQuery", query),
    ]
}

fn property_attributes(rule: &style::stylesheets::PropertyRule) -> RuleAttributes {
    use style::properties::property::DescriptorId;
    let mut attrs = vec![("name", rule.name.to_css_string())];
    for (attr, id) in [
        ("syntax", DescriptorId::Syntax),
        ("inherits", DescriptorId::Inherits),
        ("initialValue", DescriptorId::InitialValue),
    ] {
        let mut css = CssStringWriter::new();
        let _ = rule.descriptors.get(id, &mut css);
        attrs.push((attr, css));
    }
    attrs
}

pub(crate) fn rule_attributes(rule: &CssRule, guard: &SharedRwLockReadGuard) -> RuleAttributes {
    match rule {
        CssRule::Style(inner) => vec![(
            "selectorText",
            inner.read_with(guard).selectors.to_css_string(),
        )],
        CssRule::Namespace(inner) => vec![
            ("namespaceURI", inner.url.to_string()),
            (
                "prefix",
                inner
                    .prefix
                    .as_ref()
                    .map_or_default(|prefix| prefix.0.to_string()),
            ),
        ],
        CssRule::Import(inner) => import_attributes(inner, guard),
        CssRule::Media(inner) => vec![(
            "conditionText",
            inner.media_queries.read_with(guard).to_css_string(),
        )],
        CssRule::Supports(inner) => vec![("conditionText", inner.condition.to_css_string())],
        CssRule::Container(inner) => container_attributes(inner),
        CssRule::Page(inner) => vec![(
            "selectorText",
            inner.read_with(guard).selectors.to_css_string(),
        )],
        CssRule::Keyframes(inner) => vec![("name", inner.read_with(guard).name.to_css_string())],
        CssRule::LayerBlock(inner) => vec![(
            "name",
            inner.name.as_ref().map_or_default(ToCss::to_css_string),
        )],
        CssRule::LayerStatement(inner) => vec![("nameList", comma_separated(inner.names.iter()))],
        CssRule::Property(inner) => property_attributes(inner),
        CssRule::CounterStyle(inner) => {
            vec![("name", inner.read_with(guard).name().to_css_string())]
        }
        CssRule::FontFeatureValues(inner) => {
            vec![("fontFamily", comma_separated(inner.family_names.iter()))]
        }
        CssRule::FontPaletteValues(inner) => vec![
            ("name", inner.name.to_css_string()),
            ("fontFamily", comma_separated(inner.family_names.iter())),
            (
                "basePalette",
                inner
                    .base_palette
                    .as_ref()
                    .map_or_default(ToCss::to_css_string),
            ),
            (
                "overrideColors",
                comma_separated(inner.override_colors.iter()),
            ),
        ],
        CssRule::Margin(inner) => vec![("name", format!("{:?}", inner.rule_type))],
        CssRule::PositionTry(inner) => vec![("name", inner.read_with(guard).name.to_css_string())],
        _ => Vec::new(),
    }
}
