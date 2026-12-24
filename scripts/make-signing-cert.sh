#!/bin/bash
# 目的: ビルドに使う自己署名のコード署名証明書「VoiceInput Local」を作り、コード署名に対して信頼する
# 区分: external
#
# なぜ要るか:
#   - macOS の許可（マイク・アクセシビリティ・オートメーション）は署名に結びつく。毎回同じ証明書で
#     署名すれば、作り直しても許可が残る（ad-hoc 署名だと作り直すたびに取り直しになる）
#   - 同梱の key-helper は、呼び出し元が自分と同じ証明書で署名されているかを確かめる
#
# 行うこと:
#   1. 鍵と証明書を作り、ログインキーチェーンに入れる（すでにあれば作らない）
#   2. コード署名に対して信頼する設定をシステムキーチェーンに書く（sudo。管理者パスワードを聞かれる）
#
# 証明書は Mac ごとに作る（秘密鍵を持ち出さない）。やめるときは「キーチェーンアクセス」で
# 「VoiceInput Local」の証明書と秘密鍵を消す。
set -euo pipefail

CN="VoiceInput Local"
DAYS=3650

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if security find-certificate -c "$CN" >/dev/null 2>&1; then
    echo "「${CN}」はキーチェーンにあります。信頼の設定だけを行います。"
    security find-certificate -c "$CN" -p > "$work/cert.pem"
else
    echo "「${CN}」を作ります"
    # codesign が求める拡張: CA でないこと・デジタル署名・コード署名用途
    openssl req -x509 -newkey rsa:2048 -nodes -days "$DAYS" \
        -subj "/CN=$CN" \
        -keyout "$work/key.pem" -out "$work/cert.pem" \
        -addext "basicConstraints=critical,CA:FALSE" \
        -addext "keyUsage=critical,digitalSignature" \
        -addext "extendedKeyUsage=critical,codeSigning" 2>/dev/null

    # macOS は OpenSSL 3 既定の PKCS#12（SHA-256 MAC）を読めないので旧方式で固める
    openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
        -name "$CN" -out "$work/bundle.p12" -passout pass:temp \
        -macalg sha1 -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES 2>/dev/null

    security import "$work/bundle.p12" \
        -k "$HOME/Library/Keychains/login.keychain-db" \
        -P temp -T /usr/bin/codesign -T /usr/bin/security
fi

echo
echo "コード署名に対して信頼する設定を書きます（管理者パスワードを聞かれます）"
sudo security add-trusted-cert -d -r trustRoot -p codeSign \
    -k /Library/Keychains/System.keychain "$work/cert.pem"

echo
if security find-identity -v -p codesigning | grep -q "$CN"; then
    echo "「${CN}」が署名に使える状態になりました。"
else
    echo "「${CN}」が署名に使える ID の一覧に出ていません。信頼の設定が効いていない可能性があります。" >&2
    exit 1
fi
