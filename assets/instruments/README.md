# 《一笔山河》单音素材

本目录中的录音来自 Versilian Studios 的两套 [CC0 1.0](CC0-1.0.txt) 音色库。下面列出本片使用的版本和对应的源文件。每条素材是一个音或一次敲击，旋律与节奏写在 [乐谱](../../film/score.py) 中。

- [VCSL](https://github.com/sgossner/VCSL/tree/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e) 提供 Steinway B 钢琴、越南筝、马林巴和打击乐。
- [VSCO-2-CE](https://github.com/sgossner/VSCO-2-CE/tree/440300901dfe9275fd84e0b7763af1f8443ae62e) 提供大提琴组和小提琴组的拨奏、跳弓与长弓。

录音经低切、裁去前导静音、淡出和峰值归一化后，存为 48 kHz、16 位 PCM。音高以 MIDI 音符编号标记。拍手、踩镲与沙锤的编号用来区分击法。[配器程序](../../film/orchestra.py) 选择最近的采样并移调。

| 本地文件 | 音色库 | 原始路径 |
| --- | --- | --- |
| `cello-50.wav` | VSCO-2-CE | `Strings/Cello Section/susvib/susvib_D2_v1_1.wav` |
| `cello-57.wav` | VSCO-2-CE | `Strings/Cello Section/susvib/susvib_A2_v1_1.wav` |
| `cello-60.wav` | VSCO-2-CE | `Strings/Cello Section/susvib/susvib_C3_v1_1.wav` |
| `hands-0.wav` | VCSL | `Idiophones/Struck Idiophones/Claps/Clap_rr2.wav` |
| `hands-1.wav` | VCSL | `Idiophones/Struck Idiophones/Claps/SoloClap_vl3.wav` |
| `hat-0.wav` | VCSL | `Idiophones/Struck Idiophones/Hi-Hat Cymbal/HiHat_HitC_v1_rr1_Mid.wav` |
| `hat-1.wav` | VCSL | `Idiophones/Struck Idiophones/Hi-Hat Cymbal/HiHat_HitC_v2_rr2_Mid.wav` |
| `hat-2.wav` | VCSL | `Idiophones/Struck Idiophones/Hi-Hat Cymbal/HiHat_HitLoose_rr1_Mid.wav` |
| `marimba-59.wav` | VCSL | `Idiophones/Struck Idiophones/Marimba/Marimba_hit_Outrigger_B2_med_01.wav` |
| `marimba-65.wav` | VCSL | `Idiophones/Struck Idiophones/Marimba/Marimba_hit_Outrigger_F3_med_01.wav` |
| `marimba-72.wav` | VCSL | `Idiophones/Struck Idiophones/Marimba/Marimba_hit_Outrigger_C4_med_01.wav` |
| `marimba-79.wav` | VCSL | `Idiophones/Struck Idiophones/Marimba/Marimba_hit_Outrigger_G4_med_01.wav` |
| `piano-38.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_D2_vl2_rr1.wav` |
| `piano-46.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_A#2_vl2_rr1.wav` |
| `piano-50.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_D3_vl2_rr1.wav` |
| `piano-54.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_F#3_vl2_rr1.wav` |
| `piano-58.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_A#3_vl2_rr1.wav` |
| `piano-62.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_D4_vl2_rr1.wav` |
| `piano-66.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_F#4_vl2_rr1.wav` |
| `piano-70.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_A#4_vl2_rr1.wav` |
| `piano-74.wav` | VCSL | `Chordophones/Zithers/Grand Piano, Steinway B/Sus/JHPiano_Sus_Close_D5_vl2_rr1.wav` |
| `pluck-43.wav` | VSCO-2-CE | `Strings/Cello Section/pizzT/pizzT_G1_v2_RR1.wav` |
| `pluck-50.wav` | VSCO-2-CE | `Strings/Cello Section/pizzT/pizzT_D2_v2_RR1.wav` |
| `pluck-57.wav` | VSCO-2-CE | `Strings/Cello Section/pizzT/pizzT_A2_v2_RR1.wav` |
| `pluck-60.wav` | VSCO-2-CE | `Strings/Cello Section/pizzT/pizzT_C3_v2_RR1.wav` |
| `pluck-62.wav` | VSCO-2-CE | `Strings/Violin Section/Pizz/VlnEns_Pizz_D3_v2_rr1.wav` |
| `pluck-69.wav` | VSCO-2-CE | `Strings/Violin Section/Pizz/VlnEns_Pizz_A3_v2_rr1.wav` |
| `pluck-76.wav` | VSCO-2-CE | `Strings/Violin Section/Pizz/VlnEns_Pizz_E4_v2_rr1.wav` |
| `shaker-0.wav` | VCSL | `Idiophones/Struck Idiophones/Shaker, Small/Mid_ShakerHighFaster_Down_rr1.wav` |
| `shaker-1.wav` | VCSL | `Idiophones/Struck Idiophones/Shaker, Small/Mid_ShakerHighFaster_Up_rr1.wav` |
| `spiccato-43.wav` | VSCO-2-CE | `Strings/Cello Section/spic/spic_G1_v2_RR1.wav` |
| `spiccato-50.wav` | VSCO-2-CE | `Strings/Cello Section/spic/spic_D2_v2_RR1.wav` |
| `spiccato-57.wav` | VSCO-2-CE | `Strings/Cello Section/spic/spic_A2_v2_RR1.wav` |
| `spiccato-60.wav` | VSCO-2-CE | `Strings/Cello Section/spic/spic_C3_v2_RR1.wav` |
| `spiccato-62.wav` | VSCO-2-CE | `Strings/Violin Section/Spic/VlnEns_Spic_D3_v2_rr1.wav` |
| `spiccato-69.wav` | VSCO-2-CE | `Strings/Violin Section/Spic/VlnEns_Spic_A3_v2_rr1.wav` |
| `spiccato-76.wav` | VSCO-2-CE | `Strings/Violin Section/Spic/VlnEns_Spic_E4_v2_rr1.wav` |
| `violin-59.wav` | VSCO-2-CE | `Strings/Violin Section/susVib/VlnEns_susVib_B2_v1.wav` |
| `violin-66.wav` | VSCO-2-CE | `Strings/Violin Section/susVib/VlnEns_susVib_F#3_v1.wav` |
| `violin-72.wav` | VSCO-2-CE | `Strings/Violin Section/susVib/VlnEns_susVib_C4_v1.wav` |
| `violin-79.wav` | VSCO-2-CE | `Strings/Violin Section/susVib/VlnEns_susVib_G4_v1.wav` |
| `zither-51.wav` | VCSL | `Chordophones/Zithers/Dan Tranh/Normal/D#2_mf_1.wav` |
| `zither-63.wav` | VCSL | `Chordophones/Zithers/Dan Tranh/Normal/D#3_mf_1.wav` |
| `zither-66.wav` | VCSL | `Chordophones/Zithers/Dan Tranh/Normal/F#3_mf_1.wav` |
| `zither-78.wav` | VCSL | `Chordophones/Zithers/Dan Tranh/Normal/F#4_mf_1.wav` |
