// HDR (scRGB: 1.0 = 80 nits) naar gewoon beeld. Na een wijziging opnieuw vertalen met hdr.cmd.
Texture2D<float4> beeld : register(t0);
cbuffer Stand : register(b0) {
    float wit;   // hoe fel Windows gewoon wit laat zien
    float piek;  // het felste wat het spel liet zien, ten opzichte van wit
    float knie;  // tot hier blijft alles precies zoals het is
    float leeg;
    uint2 maat;
    uint2 blokken;
};

float4 vlak(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1);
}

float felst(float3 c) { return max(c.r, max(c.g, c.b)); }

float4 zet_om(float4 p : SV_Position) : SV_Target {
    float3 c = max(beeld.Load(int3(p.xy, 0)).rgb, 0) / wit;
    float m = felst(c);
    if (m > knie) {
        // Rechtdoor tot de knie, daarna steeds flauwer tot de piek precies wit is. Alle drie de
        // kleuren gaan even hard mee, dus fel oranje blijft oranje.
        float t = min((m - knie) / (piek - knie), 1), a = (piek - knie) / (1 - knie);
        c *= (knie + (1 - knie) * t * a / (1 + t * (a - 1))) / m;
    }
    c = saturate(c);
    return float4(c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055, 1);
}

// Het felste punt per blok, met 16 bij 16 steekproeven.
float4 meet(float4 p : SV_Position) : SV_Target {
    float2 blok = float2(maat) / blokken, start = floor(p.xy) * blok;
    float m = 0;
    [loop] for (uint y = 0; y < 16; y++)
        [loop] for (uint x = 0; x < 16; x++)
            m = max(m, felst(beeld.Load(int3(start + (float2(x, y) + 0.5) / 16 * blok, 0)).rgb));
    return m / wit;
}
