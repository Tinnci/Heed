import stylelint from "stylelint";

const { createPlugin, utils } = stylelint;

const borderStyleRuleName = "heed/require-border-width-with-border-style";
const borderStyleMessages = utils.ruleMessages(borderStyleRuleName, {
  missingWidth: () =>
    "Setting border-style without border-width defaults to 3px medium borders when Tailwind preflight is disabled.",
});

const requireBorderWidthWithBorderStyle = createPlugin(
  borderStyleRuleName,
  (primaryOption) => (root, result) => {
    if (!primaryOption) return;
    root.walkRules((rule) => {
      let styleDecl = null;
      let hasWidth = false;
      rule.each((node) => {
        if (node.type !== "decl") return;
        const prop = node.prop.toLowerCase();
        if (prop === "border-style") styleDecl = node;
        if (
          prop === "border" ||
          prop === "border-width" ||
          prop === "border-top-width" ||
          prop === "border-right-width" ||
          prop === "border-bottom-width" ||
          prop === "border-left-width"
        ) {
          hasWidth = true;
        }
      });
      if (styleDecl && !hasWidth) {
        utils.report({
          message: borderStyleMessages.missingWidth(),
          node: styleDecl,
          result,
          ruleName: borderStyleRuleName,
        });
      }
    });
  },
);
requireBorderWidthWithBorderStyle.ruleName = borderStyleRuleName;
requireBorderWidthWithBorderStyle.messages = borderStyleMessages;

const layerOrderRuleName = "heed/require-layer-order-before-imports";
const layerOrderMessages = utils.ruleMessages(layerOrderRuleName, {
  missingOrLate: () =>
    "Declare '@layer theme, base, components, utilities;' before any @import so Tailwind utilities override @layer base.",
});

const requireLayerOrderBeforeImports = createPlugin(
  layerOrderRuleName,
  (primaryOption) => (root, result) => {
    if (!primaryOption) return;
    const filePath = root.source?.input?.file ?? "";
    if (!filePath.endsWith("component-base.css")) return;

    let seenLayerOrder = false;
    let firstImport = null;
    root.each((node) => {
      if (node.type !== "atrule") return;
      if (node.name === "layer" && node.nodes == null) {
        const normalized = node.params.replace(/\s+/g, " ").trim();
        if (normalized === "theme, base, components, utilities") {
          seenLayerOrder = true;
        }
      }
      if (node.name === "import" && !firstImport) {
        firstImport = node;
        if (!seenLayerOrder) {
          utils.report({
            message: layerOrderMessages.missingOrLate(),
            node,
            result,
            ruleName: layerOrderRuleName,
          });
        }
      }
    });
    if (!seenLayerOrder && !firstImport) {
      utils.report({
        message: layerOrderMessages.missingOrLate(),
        node: root,
        result,
        ruleName: layerOrderRuleName,
      });
    }
  },
);
requireLayerOrderBeforeImports.ruleName = layerOrderRuleName;
requireLayerOrderBeforeImports.messages = layerOrderMessages;

const noKeyframesRuleName = "heed/no-handwritten-keyframes";
const noKeyframesMessages = utils.ruleMessages(noKeyframesRuleName, {
  rejected: (name) =>
    `Unexpected "${name}". Use tailwindcss-motion or Tailwind utilities instead of hand-written CSS animations.`,
});

const noHandwrittenKeyframes = createPlugin(noKeyframesRuleName, (primaryOption) => (root, result) => {
  if (!primaryOption) return;
  root.walkAtRules("keyframes", (atRule) => {
    utils.report({
      message: noKeyframesMessages.rejected("@keyframes"),
      node: atRule,
      result,
      ruleName: noKeyframesRuleName,
    });
  });
  root.walkDecls(/^animation(?:-name)?$/i, (decl) => {
    utils.report({
      message: noKeyframesMessages.rejected(decl.prop),
      node: decl,
      result,
      ruleName: noKeyframesRuleName,
    });
  });
});
noHandwrittenKeyframes.ruleName = noKeyframesRuleName;
noHandwrittenKeyframes.messages = noKeyframesMessages;

export default [
  requireBorderWidthWithBorderStyle,
  requireLayerOrderBeforeImports,
  noHandwrittenKeyframes,
];
