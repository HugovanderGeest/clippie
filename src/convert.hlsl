// Draws a captured frame straight into the picture for the encoder: smaller, normal colors, NV12.
// HDR comes in as scRGB (1.0 = 80 nits). Compile again with convert.cmd after a change.
Texture2D<float4> frame : register(t0);
SamplerState smooth : register(s0);
cbuffer State : register(b0) {
    float white;   // how bright Windows shows normal white, or 0 for a frame without HDR
    float peak;    // the brightest the game has shown, relative to white
    float knee;    // up to here everything stays exactly as it is
    float pad;
    float2 size;   // the game, in pixels; the texture can be bigger
    float2 whole;  // the texture
    float2 step;   // how many pixels of the game go into one pixel of the clip
    float2 blocks;
};

struct Spot {
    float4 p : SV_Position;
    float2 at : AT;
};

Spot quad(uint i : SV_VertexID) {
    float2 c = float2(i == 1 ? 2 : 0, i == 2 ? 2 : 0);
    Spot s = { float4(c.x * 2 - 1, 1 - c.y * 2, 0, 1), c * size };
    return s;
}

float brightest(float3 c) { return max(c.r, max(c.g, c.b)); }

float3 normal(float3 c) {
    if (white == 0) return c;
    c = max(c, 0) / white;
    float m = brightest(c);
    if (m > knee) {
        // Straight up to the knee, then flatter and flatter until the peak is exactly white. All
        // three colors move together, so bright orange stays orange.
        float t = min((m - knee) / (peak - knee), 1), a = (peak - knee) / (1 - knee);
        c *= (knee + (1 - knee) * t * a / (1 + t * (a - 1))) / m;
    }
    c = saturate(c);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055;
}

float3 spot(float2 at) { return normal(frame.SampleLevel(smooth, min(at, size - 0.5) / whole, 0).rgb); }

// All pixel middles from 0 to x added up; a pixel that is only partly in there counts for that part.
float2 middles(float2 x) {
    float2 n = floor(x);
    return n * n / 2 + (x - n) * (n + 0.5);
}

// Where to look between a and b, so that the sampler mixes every pixel in there for its exact share.
float2 between(float2 a, float2 b) {
    float2 n = floor(a);
    return n + (middles(b - n) - middles(a - n)) / (b - a);
}

// The average of an area, in four spots. That keeps thin lines and small letters sharp.
float3 area(float2 at, float2 size) {
    float2 a = between(at - size / 2, at), b = between(at, at + size / 2);
    return (spot(a) + spot(b) + spot(float2(a.x, b.y)) + spot(float2(b.x, a.y))) / 4;
}

static const float3 BT709 = { 0.2126, 0.7152, 0.0722 };

float luma(Spot s) : SV_Target { return (16 + 219 * dot(area(s.at, step), BT709)) / 255; }

// Half the size, and by agreement in line with the left one of every two pixels.
float2 chroma(Spot s) : SV_Target {
    float3 c = area(s.at - float2(step.x / 2, 0), step * 2);
    return (128 + 224 * (c.br - dot(c, BT709)) / float2(1.8556, 1.5748)) / 255;
}

// The brightest point per block, from 16 by 16 samples.
float4 measure(Spot s) : SV_Target {
    float2 block = size / blocks, start = floor(s.p.xy) * block;
    float m = 0;
    [loop] for (uint y = 0; y < 16; y++)
        [loop] for (uint x = 0; x < 16; x++)
            m = max(m, brightest(frame.Load(int3(start + (float2(x, y) + 0.5) / 16 * block, 0)).rgb));
    return m / white;
}
