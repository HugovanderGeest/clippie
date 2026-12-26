// HDR (scRGB: 1.0 = 80 nits) to a normal picture. Compile again with hdr.cmd after a change.
Texture2D<float4> frame : register(t0);
cbuffer State : register(b0) {
    float white;  // how bright Windows shows normal white
    float peak;   // the brightest the game has shown, relative to white
    float knee;   // up to here everything stays exactly as it is
    float pad;
    uint2 size;
    uint2 blocks;
};

float4 quad(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1);
}

float brightest(float3 c) { return max(c.r, max(c.g, c.b)); }

float4 convert(float4 p : SV_Position) : SV_Target {
    float3 c = max(frame.Load(int3(p.xy, 0)).rgb, 0) / white;
    float m = brightest(c);
    if (m > knee) {
        // Straight up to the knee, then flatter and flatter until the peak is exactly white. All
        // three colors move together, so bright orange stays orange.
        float t = min((m - knee) / (peak - knee), 1), a = (peak - knee) / (1 - knee);
        c *= (knee + (1 - knee) * t * a / (1 + t * (a - 1))) / m;
    }
    c = saturate(c);
    return float4(c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055, 1);
}

// The brightest point per block, from 16 by 16 samples.
float4 measure(float4 p : SV_Position) : SV_Target {
    float2 block = float2(size) / blocks, start = floor(p.xy) * block;
    float m = 0;
    [loop] for (uint y = 0; y < 16; y++)
        [loop] for (uint x = 0; x < 16; x++)
            m = max(m, brightest(frame.Load(int3(start + (float2(x, y) + 0.5) / 16 * block, 0)).rgb));
    return m / white;
}
