# Clipper

Druk op F2 en de laatste 30 seconden van je spel staan als mp4 op je schijf. Klein genoeg voor Discord zonder Nitro.

Gemaakt omdat de bestaande clipprogramma's veel meer doen dan ik nodig heb, en daar ook naar draaien. Clipper is één exe van 0,6 MB, zonder account of internetverbinding.

## Wat het doet

- Merkt zelf dat er een spel start en begint dan met opnemen. Zonder spel doet het niets.
- Bewaart de laatste 30 seconden met F2, in 60 beelden per seconde, altijd onder 20 MB.
- Neemt al het geluid van je pc op, ook als dat over meerdere apparaten verdeeld is zoals bij een GoXLR, plus je microfoon.
- Laat een berichtje over je spel zien zonder je eruit te halen.
- Heeft een venster om een clip in te korten en ergens op in te zoomen. Eén knop zet het stukje op je klembord, plakken in Discord of WhatsApp kan meteen.
- Kan tegen HDR-schermen: de clip krijgt gewone kleuren en wordt niet te fel.

## Verbruik

Gemeten op een laptop met een RTX 5070 Ti, spel op 3440x1440 met HDR:

| | |
| --- | --- |
| Werkgeheugen tijdens het opnemen | 80 tot 110 MB |
| Processor | 4 tot 10% van één kern |
| HDR omrekenen | minder dan 0,1 ms per beeld op de videokaart |

De videokaart comprimeert het beeld met zijn eigen videochip. De laatste 30 seconden staan in het geheugen, dus er wordt pas iets naar je schijf geschreven als je clipt.

## Downloaden

Je hebt Windows 11 nodig en een videokaart met H.264-encoder (vrijwel elke).

1. Download [clipper.exe](https://github.com/HugovanderGeest/clipper/releases/latest/download/clipper.exe) en zet hem in een eigen map. De instellingen komen ernaast te staan.
2. Start hem. Bij de klok komt een icoontje: klik voor je clips, rechtsklik voor de instellingen.
3. Moet hij met Windows meestarten? Druk op Windows+R, typ `shell:startup` en zet daar een snelkoppeling naar `clipper.exe` neer.

Windows kan bij de eerste keer waarschuwen dat de maker onbekend is, want de exe is niet ondertekend. Vertrouw je dat niet, bouw hem dan zelf.

De clips komen in `Video's\Clips`, in een map per spel.

## Zelf bouwen

Daarvoor heb je [Rust](https://rustup.rs) nodig. De installatie van Rust vraagt zelf om de Visual Studio Build Tools als je die nog mist.

```powershell
git clone https://github.com/HugovanderGeest/clipper
cd clipper
powershell -ExecutionPolicy Bypass -File installeer.ps1
```

Dat bouwt het programma, zet het in de map `Clipper` in je gebruikersmap en start het voortaan mee met Windows. De exe bij de downloads is gemaakt met `maak-exe.ps1`.

## Instellingen

Staan in `instellingen.txt` naast het programma, met uitleg erbij. De toets, de lengte, de maximale grootte, de beeldhoogte, de microfoon en de map zijn aan te passen. Herkent Clipper een spel niet, zet de naam van het exe-bestand dan bij `extra_spellen`.

## Hoe het werkt

Er draait één klein programma dat slaapt tot Windows meldt dat er een ander venster vooraan staat. Is dat een spel, dan start het een tweede proces voor de opname. Sluit je het spel, dan stopt dat proces en is al het geheugen weer vrij.

| Bestand | Wat erin zit |
| --- | --- |
| `wacht.rs`, `spel.rs` | wachten op een spel en het herkennen, het icoontje bij de klok |
| `opnemer.rs`, `popup.rs` | F2 en het berichtje over het spel |
| `opname.rs` | beeld van Windows naar de encoder, en de laatste 30 seconden in het geheugen |
| `hdr.rs`, `hdr.hlsl` | HDR omrekenen naar gewone kleuren |
| `geluid.rs` | pc-geluid en microfoon |
| `clip.rs`, `bewerk.rs` | de mp4 schrijven, inkorten en inzoomen |
| `knipvenster.rs`, `teken.rs`, `klembord.rs` | het venster om te knippen |

Het beeld komt via Windows Graphics Capture, dezelfde weg als het schermdelen van Windows zelf. Clipper komt dus niet aan het spel of het geheugen ervan.

## Testen

```powershell
cargo test --lib
```

Met een nepspel kun je de hele opname proberen zonder echt spel. Start eerst het ene en in een tweede venster het andere:

```powershell
cargo run --release --example testspel -- 0 0 1920 1080 60 20 bodem
cargo run --release --example proef -- test.mp4 10 8
```

Heb je `hdr.hlsl` veranderd, draai dan `src\hdr.cmd` om de shaders opnieuw te vertalen.
