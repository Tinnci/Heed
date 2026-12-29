import {
  noApplyPlugin,
  noArbitraryValuePlugin,
  noInvalidApplyPlugin,
  noInvalidThemeFunctionPlugin,
} from "stylelint-plugin-tailwindcss";

/** @type {import('stylelint').Config} */
export default {
  plugins: [
    "./scripts/stylelint-heed-rules.mjs",
    noInvalidApplyPlugin,
    noInvalidThemeFunctionPlugin,
    noArbitraryValuePlugin,
    noApplyPlugin,
  ],
  ignoreFiles: ["dist/**", "node_modules/**", "src/generated/**", "src-tauri/**"],
  rules: {
    // Tailwind v4 CSS-first directives & functions
    "at-rule-no-unknown": [
      true,
      {
        ignoreAtRules: [
          "theme",
          "custom-variant",
          "plugin",
          "apply",
          "utility",
          "variant",
          "source",
          "config",
        ],
      },
    ],
    "function-no-unknown": [
      true,
      {
        ignoreFunctions: ["theme", "--alpha", "--spacing"],
      },
    ],
    "tailwindcss/no-invalid-apply": true,
    "tailwindcss/no-invalid-theme-function": true,
    "tailwindcss/no-arbitrary-value": [true, { severity: "warning" }],
    "tailwindcss/no-apply": [true, { severity: "warning" }],

    // Error prevention & cascade safety (aligned with stylelint-config-recommended / standard)
    "block-no-empty": true,
    "color-no-invalid-hex": true,
    "comment-no-empty": true,
    "custom-property-no-missing-var-function": true,
    "declaration-block-no-duplicate-properties": [
      true,
      {
        ignore: ["consecutive-duplicates-with-different-values"],
      },
    ],
    "declaration-block-no-shorthand-property-overrides": true,
    "no-invalid-double-slash-comments": true,
    "property-no-unknown": true,
    "color-function-notation": "modern",

    // Design-token & accessibility guardrails
    "declaration-property-custom-property-allowed-list": [
      {
        "/^border-radius$/": [/^--heed-radius-/, /^--radius/],
        color: [
          /^--heed-(text|primary|on-primary|danger|on-danger)/,
          /^--(foreground|muted-foreground|primary|primary-foreground|secondary-foreground|accent-foreground|destructive|danger|text-primary|text-secondary|on-accent|on-danger|card-foreground|popover-foreground)$/,
        ],
        "background-color": [
          /^--heed-(surface|canvas|list|selected|hover|primary|danger)/,
          /^--(background|card|popover|primary|secondary|muted|accent|destructive|surface|canvas|list-surface|selected|hover|danger)$/,
        ],
        "border-color": [
          /^--heed-(border|primary|danger)/,
          /^--(border|input|ring|primary|danger|destructive)$/,
        ],
      },
      {
        severity: "warning",
        message: "Use canonical Heed or semantic theme custom properties instead of ad-hoc tokens.",
      },
    ],
    "declaration-no-important": [true, { severity: "warning" }],
    "no-descending-specificity": [true, { severity: "warning" }],
    "declaration-property-value-disallowed-list": [
      {
        "/^outline$/": ["none", "0"],
      },
      {
        severity: "warning",
        message: "Avoid removing focus outlines without an accessible :focus-visible replacement.",
      },
    ],

    // Project-specific guardrails (Tailwind v4 without preflight)
    "heed/require-border-width-with-border-style": true,
    "heed/require-layer-order-before-imports": true,
    "heed/no-handwritten-keyframes": true,
  },
};
