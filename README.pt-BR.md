<div align="center">
  <img src="assets/icon/prime-files.png" alt="Prime Files" width="112" height="112">

  # Prime Files

  Gerenciador de arquivos nativo em Rust para o ecossistema Prime.
</div>

[English](README.md) · **Português**

## Baixar

[Releases oficiais do Prime Files](https://github.com/jaydumisuni/Prime-Files/releases).

A prévia Linux x86_64 é a primeira versão qualificada. Windows e macOS ainda
não foram qualificados nesta prévia. Baixe somente deste repositório. As
atualizações são manuais até a qualificação do canal próprio.

Extraia o tar.gz do Linux e execute `./install.sh` como usuário normal.
O instalador confere os hashes SHA-256; o gerenciador padrão não é substituído.

## Recursos

- Aparência Prime Glass, abas, painéis duplos, visualização e atalhos.
- This Machine, navegação por volumes, caminho editável e ações de pasta.
- Cópia nativa com pausa, retomada, cancelamento e recuperação.
- Prime Drop, fila, transferências entre pares e progresso.

A interoperabilidade com AirDrop e Quick Share de telefones, ejeção física
de USB, Windows e macOS ainda não está qualificada pela prévia Linux.

## Compilar

```bash
cargo build --locked --profile dist -p prime-files
```

## Licença e créditos

MIT, veja [LICENSE](LICENSE). O projeto usa código Nohrs e do
[CakeDev4k Prime Files](https://github.com/CakeDev4k/prime-files), além da
implementação RustyFiles para transferências próximas. Os avisos de direitos
autorais originais são preservados.
