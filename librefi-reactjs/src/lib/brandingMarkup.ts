import { createElement, type ReactNode } from "react";

const ALLOWED_TAGS = new Set(["h1", "h2", "h3", "p", "span", "strong", "b", "em", "i", "small", "div", "br"]);
const FONT_SIZES: Record<string, string> = {
    "text-xs": "0.75rem", "text-sm": "0.875rem", "text-base": "1rem",
    "text-lg": "1.125rem", "text-xl": "1.25rem", "text-2xl": "1.5rem",
    "text-3xl": "1.875rem", "text-4xl": "2.25rem", "text-5xl": "3rem"
};
const COLORS: Record<string, string> = {
    "text-black": "#000000", "text-white": "#ffffff",
    "text-yellow-300": "#fde047", "text-yellow-400": "#facc15", "text-yellow-500": "#eab308",
    "text-gray-400": "#9ca3af", "text-gray-500": "#6b7280", "text-gray-600": "#4b5563",
    "text-gray-700": "#374151", "text-gray-800": "#1f2937", "text-gray-900": "#111827",
    "text-red-500": "#ef4444", "text-green-500": "#22c55e", "text-blue-500": "#3b82f6"
};
const WEIGHTS: Record<string, number> = {
    "font-normal": 400, "font-medium": 500, "font-semibold": 600,
    "font-bold": 700, "font-extrabold": 800, "font-black": 900
};

function classStyles(className: string): Record<string, string | number> {
    const style: Record<string, string | number> = {};
    for (const token of className.split(/\s+/).filter(Boolean)) {
        if (FONT_SIZES[token]) style.fontSize = FONT_SIZES[token];
        else if (COLORS[token]) style.color = COLORS[token];
        else if (WEIGHTS[token]) style.fontWeight = WEIGHTS[token];
        else if (token === "tracking-tight") style.letterSpacing = "-0.025em";
        else if (token === "tracking-tighter") style.letterSpacing = "-0.05em";
        else if (token === "tracking-wide") style.letterSpacing = "0.025em";
        else if (token === "tracking-wider") style.letterSpacing = "0.05em";
        else if (token === "text-center") style.textAlign = "center";
        else if (token === "text-left") style.textAlign = "left";
        else if (token === "text-right") style.textAlign = "right";
        else if (token === "leading-none") style.lineHeight = 1;
        else if (token === "leading-tight") style.lineHeight = 1.25;
        else if (token === "leading-normal") style.lineHeight = 1.5;
        else if (token === "ml-1") style.marginLeft = "0.25rem";
        else if (token === "ml-2") style.marginLeft = "0.5rem";
        else if (token === "mr-1") style.marginRight = "0.25rem";
        else if (token === "mr-2") style.marginRight = "0.5rem";
        else if (token === "mt-1") style.marginTop = "0.25rem";
        else if (token === "mt-2") style.marginTop = "0.5rem";
        else if (token === "mb-1") style.marginBottom = "0.25rem";
        else if (token === "mb-2") style.marginBottom = "0.5rem";
        else {
            const arbitraryTracking = token.match(/^tracking-\[(-?\d+(?:\.\d+)?(?:em|px|rem))\]$/);
            const arbitrarySize = token.match(/^text-\[(-?\d+(?:\.\d+)?(?:px|rem|em))\]$/);
            if (arbitraryTracking) style.letterSpacing = arbitraryTracking[1];
            if (arbitrarySize) style.fontSize = arbitrarySize[1];
        }
    }
    return style;
}

/**
 * Renders a deliberately limited JSX-like markup language. It never evaluates
 * JavaScript and only creates a small allowlist of React elements/attributes.
 * Supported tags: h1-h3, p, span, strong, b, em, i, small, div, br.
 * Supported attributes: className (Tailwind-style utility subset).
 */
export function BrandingMarkup({ source, fallback }: { source: string; fallback?: ReactNode }) {
    if (!source.trim()) return fallback ?? null;
    if (typeof DOMParser === "undefined") return fallback ?? source;

    try {
        const document = new DOMParser().parseFromString(source, "text/html");
        const renderNode = (node: Node, key: string): ReactNode => {
            if (node.nodeType === Node.TEXT_NODE) return node.textContent?.trim() || null;
            if (node.nodeType !== Node.ELEMENT_NODE) return null;
            const element = node as HTMLElement;
            const tag = element.tagName.toLowerCase();
            if (!ALLOWED_TAGS.has(tag)) return element.textContent;
            const className = element.getAttribute("className") || element.getAttribute("classname") || element.getAttribute("class") || "";
            const children = tag === "br" ? undefined : Array.from(element.childNodes).map((child, index) => renderNode(child, `${key}-${index}`));
            return createElement(tag, { key, style: classStyles(className) }, ...(children ?? []));
        };
        return Array.from(document.body.childNodes).map((node, index) => renderNode(node, String(index)));
    } catch {
        return fallback ?? source;
    }
}
