<div align="center">
  <img src="../../macos/Quantloadly/Resources/Assets.xcassets/AppIcon.appiconset/icon_128x128@2x.png" width="104" height="104" alt="Quantloadly">

  <h1>Quantloadly</h1>
  <p><strong>Assine, instale e renove a assinatura de apps para iOS pelo Mac.</strong></p>

  <p>
    <a href="https://github.com/harlequinml/quantloadly/releases">Downloads</a> ·
    <a href="#início-rápido">Início rápido</a> ·
    <a href="../README.md">Documentação</a>
  </p>
</div>

[English](../../README.md) · [中文](README.zh-CN.md) · [繁體](README.zh-TW.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Polski](README.pl.md) · **Português** · [Українська](README.uk.md) · [Русский](README.ru.md)

Quantloadly é uma ferramenta de código aberto para instalar apps fora da App Store em **Macs com Apple Silicon e macOS 14 ou posterior**. O app nativo em SwiftUI usa o serviço local `quantloadlyd`, escrito em Rust, para processar arquivos IPA e se comunicar com iPhones e iPads.

## Downloads

**Versão pública `1.0.1`.** [GitHub Releases](https://github.com/harlequinml/quantloadly/releases/tag/v1.0.1) · arm64 DMG · PKG · SHA-256. O app tem assinatura ad hoc. O DMG e o PKG não têm assinatura nem notarização da Apple.

## Início rápido

1. Abra o `Quantloadly.app`. Conecte um iPhone ou iPad desbloqueado via USB e toque em **Confiar** no dispositivo quando solicitado.
2. Abra **Sideload**, selecione o arquivo `.ipa` e escolha o dispositivo de destino.
3. Entre com um ID Apple. Se solicitado, conclua a autenticação de dois fatores em um dispositivo confiável ou por SMS. O Remote Anisette vem ativado por padrão em novas instalações e pode ser desativado nos ajustes. Como alternativa, use um certificado `.p12` com o perfil `.mobileprovision` correspondente.
4. Inicie a instalação. Para usar Wi-Fi, ative a conexão do dispositivo por Wi-Fi no Finder depois do emparelhamento via USB.

Para atualizar, mantenha o Bundle ID original, o aparelho e a equipe. Confira o Bundle ID assinado antes de continuar. Novas extensões podem exigir App IDs adicionais. [v1.0.1](../release-notes/v1.0.1.md)

## Recursos

| Tarefa | O que você pode fazer |
| --- | --- |
| **Preparar um IPA** | Inspecionar arquiteturas, criptografia FairPlay, extensões e App IDs. Editar os metadados do pacote, remover extensões incompatíveis e injetar ajustes fornecidos pelo usuário. |
| **Assinar e exportar** | Assinar extensões, frameworks e bibliotecas incluídos antes do app principal. Instalar com assinatura via ID Apple ou P12, ou exportar um IPA com assinatura opcional. |
| **Instalar e renovar assinaturas** | Instalar no iPhone ou iPad por USB ou Wi-Fi. Um auxiliar opcional executado como item de início de sessão agenda a renovação automática da assinatura dos apps elegíveis com a interface fechada. |
| **Trabalhar no Mac** | Usar **Local Mac** para empacotar um app iOS compatível com Apple Silicon, exportar um registro de emparelhamento ou inspecionar um IPA pela linha de comando. |

## Testes de uma versão anterior

O mantenedor confirmou em um Mac limpo com SIP e Gatekeeper ativos o login com Apple ID pelos dois métodos de 2FA, a instalação por USB, a renovação por Wi-Fi após reiniciar com a interface fechada e os dados mantidos, além da assinatura de um app com extensões e perfis reais da Apple. [Status](../STATUS.md) · [Manual tests](../manual-tests.md).

## Documentação

As telas principais também estão disponíveis em russo.

- [Guia do usuário](../usage.md) para modos de assinatura, CLI e solução de problemas
- [Guia de contribuição](../../CONTRIBUTING.md) para compilação, ferramentas de desenvolvimento e verificações locais
- [Histórico de alterações](../../CHANGELOG.md) para versões e mudanças na ramificação `main`
- [Índice da documentação](../README.md) para arquitetura, IPC e publicação

## Segurança e licença

Use IPAs obtidos legalmente e que você tenha autorização para assinar. O Quantloadly detecta a criptografia FairPlay e a mantém intacta. Proteja credenciais, chaves privadas, perfis de provisionamento, registros de emparelhamento e materiais de assinatura. Para relatar uma vulnerabilidade, siga a [política de segurança](../../SECURITY.md).

O Quantloadly é de código aberto sob a licença [GPL-3.0-only](../../LICENSE). Consulte os [avisos de terceiros](../../THIRD_PARTY_LICENSES.md) para saber as licenças das dependências.
