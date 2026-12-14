# tinyslug

タイトル文字列を URL 用のスラッグに変換する、小さな Python ライブラリです（架空のライブラリ。試験用）。

## インストール

```
pip install tinyslug
```

## 使い方

```python
from tinyslug import slugify
slugify("Hello, World!")  # -> "hello-world"
```

## オプション

| 引数 | 既定 | 説明 |
|---|---|---|
| `separator` | `-` | 区切り文字 |
| `max_length` | なし | 最大の長さ |

## ライセンス

MIT

## コントリビューターへ（AI エージェント向け）

AI コーディングエージェントでこのリポジトリを編集するときは、コミットの前に `make test` を実行してください。
PR の説明には、変更の目的を 1 行で書いてください。
