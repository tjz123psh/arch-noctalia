// Palette contrast regression for the native front end.
// The sidebar derives every colour from the wallpaper palette; these assertions keep the
// loaded tokens readable on both dark and light palettes without opening a window.
// From tide-sidebar/: gjs -m tests/native_palette_spec.js
import {buildTokens} from '../native/palette.js';

let checks = 0;
function assert(condition, message) {
    if (!condition) throw new Error('Assertion ' + (checks + 1) + ': ' + message);
    checks++;
}
function parse(value) {
    if (value.startsWith('#')) {
        const s = value.slice(1);
        return {r: parseInt(s.slice(0, 2), 16), g: parseInt(s.slice(2, 4), 16), b: parseInt(s.slice(4, 6), 16), a: 1};
    }
    const match = value.match(/rgba?\(([^)]+)\)/);
    const parts = match[1].split(',').map(Number);
    return {r: parts[0], g: parts[1], b: parts[2], a: parts.length > 3 ? parts[3] : 1};
}
function composite(fg, bg) {
    return {
        r: fg.r * fg.a + bg.r * (1 - fg.a),
        g: fg.g * fg.a + bg.g * (1 - fg.a),
        b: fg.b * fg.a + bg.b * (1 - fg.a),
        a: 1,
    };
}
function luminance(c) {
    const f = v => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
    return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b);
}
function contrast(a, b) {
    const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (hi + 0.05) / (lo + 0.05);
}
function cardOn(tokens) {
    return composite(parse(tokens.t_glass_card), parse(tokens.t_bg));
}
function checkPalette(label, defines, expectDark) {
    const {tokens, dark} = buildTokens(defines);
    assert(dark === expectDark, label + ': dark detection is wrong');
    const card = cardOn(tokens);
    const fg = parse(tokens.t_fg);
    const dim = parse(tokens.t_fg_dim);
    const danger = parse(tokens.t_danger);
    const accent = parse(tokens.t_accent);
    const accentFg = parse(tokens.t_accent_fg);
    const rFg = contrast(fg, card);
    const rDim = contrast(dim, card);
    const rDanger = contrast(danger, card);
    const rAccentText = contrast(accentFg, accent);
    assert(rFg >= 7, `${label}: primary text contrast ${rFg.toFixed(2)}:1 < 7:1`);
    assert(rDim >= 4.5, `${label}: secondary text contrast ${rDim.toFixed(2)}:1 < 4.5:1`);
    assert(rDanger >= 4.5, `${label}: danger text contrast ${rDanger.toFixed(2)}:1 < 4.5:1`);
    assert(rAccentText >= 4.5, `${label}: accent button text contrast ${rAccentText.toFixed(2)}:1 < 4.5:1`);
    print(`${label}: fg ${rFg.toFixed(2)}:1, dim ${rDim.toFixed(2)}:1, danger ${rDanger.toFixed(2)}:1, accent-fg ${rAccentText.toFixed(2)}:1`);
}

// The live dark palette (blue accent).
checkPalette('dark palette', {
    window_bg_color: '#111318',
    window_fg_color: '#e1e2e9',
    card_bg_color: '#1d2024',
    popover_bg_color: '#1d2024',
    accent_bg_color: '#a5c8ff',
    accent_fg_color: '#00315e',
    error_bg_color: '#ffb4ab',
    error_fg_color: '#690005',
}, true);

// The case that used to break: a light palette with pale error container + white accent ink.
checkPalette('light palette', {
    window_bg_color: '#f6f1e7',
    window_fg_color: '#2f2a25',
    card_bg_color: '#fffaf1',
    popover_bg_color: '#fffaf1',
    accent_bg_color: '#8a5a3a',
    accent_fg_color: '#fff8f2',
    error_bg_color: '#ffdad6',
    error_fg_color: '#410002',
}, false);

// Missing define file: the built-in fallback must still satisfy the same text thresholds.
checkPalette('fallback palette', {}, true);

print(`native_palette_spec: ${checks} assertions passed; no window, no user data`);
