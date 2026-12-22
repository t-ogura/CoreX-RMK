# 最新のRMKで動くCoreXファームウェア（開発中）

RMK本家（`dc3ed9e7`、2026-12-21）を土台に、CoreXの機能を移したものです。
対象は次の組み合わせだけです。

- 右: CoreX Rev1.1（Minew MS88SF3）、PORT1 FPCエンコーダー、PORT2 PAW3222トラックボール
- 左: Cornix純正基板

## できること

- 接続先5台、同時接続3台（`right/keyboard.toml` の `num_ble_profiles` / `max_connections`）
- 左右の通信にLE Coded PHY（S2）を使用
- ボール、レイヤー3でのスクロール、オートマウス、エンコーダー、状態ランプ
- Prospectorスキャナー向けの状態表示
- 左右は自動で登録されます（キー操作は不要）

## まだないもの

フリック操作、トラックパッド、CoreX左用モジュール、左右の登録操作とその表示、
CoreX版のUSBクロック管理、電池電圧の範囲外判定。

## 構成

| 場所 | 内容 |
| --- | --- |
| `rmk/` | RMK本家のクレート。CoreX用の変更は、取り込みとは別のコミット |
| `right/` `left/` `shared/` | 左右のファームウェアと共通部分 |
| `rmk-status-advertiser/` | Prospector向けの状態を組み立てるクレート |
| `tools/git` | 保存データの判定に使う値を固定する（変えると設定と登録が消える） |

## ビルド

```sh
./build.sh right
./build.sh left
```

UF2は `target/firmware/` にできます。左右の通信形式が公式版と違うため、
必ず左右の両方に書き込んでください。公式版から移るときは、保存した設定と
Bluetoothの登録が消えます。

`right/keyboard.toml` の配列は作者（t-ogura）個人のものです。
