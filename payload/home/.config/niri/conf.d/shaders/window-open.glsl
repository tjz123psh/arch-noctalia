vec4 open_color(vec3 coords_geo, vec3 size_geo) {
    float t = clamp(niri_clamped_progress, 0.0, 1.0);
    float u = t * t - 1.0;
    float grow = 1.0 + 3.3 * u * u * u + 2.3 * u * u;

    vec2 scale = mix(vec2(0.88, 0.84), vec2(1.0), grow);
    vec2 offset = vec2(0.0, 32.0 * (1.0 - grow) / max(size_geo.y, 1.0));
    vec2 sample_geo = (coords_geo.xy - vec2(0.5) - offset) / scale + vec2(0.5);
    coords_geo = vec3(sample_geo, 1.0);
    vec3 coords_tex = niri_geo_to_tex * coords_geo;

    vec4 color = vec4(0.0);
    if (0.0 <= coords_geo.x && coords_geo.x <= 1.0
            && 0.0 <= coords_geo.y && coords_geo.y <= 1.0) {
        color = texture2D(niri_tex, coords_tex.xy);
    }

    // 约147ms显清楚，余下的舒展和回弹都可见；保持预乘透明度。
    float opacity = smoothstep(0.0, 0.32, t);
    return color * opacity;
}
