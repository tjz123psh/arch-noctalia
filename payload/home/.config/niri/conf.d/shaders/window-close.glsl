vec4 close_color(vec3 coords_geo, vec3 size_geo) {
    float t = clamp(niri_clamped_progress, 0.0, 1.0);
    float shrink = smoothstep(0.0, 1.0, t);

    vec2 scale = mix(vec2(1.0), vec2(0.84, 0.90), shrink);
    scale.y -= 0.048 * shrink * (1.0 - shrink);
    vec2 offset = vec2(0.0, 30.0 * shrink / max(size_geo.y, 1.0));
    coords_geo = vec3((coords_geo.xy - vec2(0.5) - offset) / scale + vec2(0.5), 1.0);
    vec3 coords_tex = niri_geo_to_tex * coords_geo;
    vec4 color = texture2D(niri_tex, coords_tex.xy);

    // 中途仍保留约71%原不透明度，让收拢过程看得清，不留长透明尾巴。
    float opacity = 1.0 - smoothstep(0.22, 1.0, t);
    return color * opacity;
}
