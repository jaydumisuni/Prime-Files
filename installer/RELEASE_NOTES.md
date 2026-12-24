## Prime Files 0.3.16 — preview candidate

- Native ZIP compression from selected files/folders, cancellable input-byte progress, collision-safe output and nested/empty-folder support.
- Password entry for native legacy ZIP and AES ZIP, plus qualified installed 7-Zip/unrar support for protected archives. No password storage or command-line password arguments.
- Optional independent Quick Share provider consumer, real discovery/consent/PIN status and transfer receipts. The separate provider is not bundled and mobile interoperability remains unqualified; native AirDrop is not implemented.
- Native Windows/Linux package, source manifests and physical QA required before release promotion. The 0.3.15 release remains the public baseline until then.

## Prime Files 0.3.14

Explorador de arquivos para Windows, rápido, escrito em Rust.

### Novidades da 0.3.14

- **Salvar, abrir e escolher pasta de outros programas no Prime Files**: as janelas do Windows para salvar, abrir, importar e escolher pasta viram uma tela do Prime Files, inclusive no Premiere e nas janelas antigas de abrir e de pasta. "Usar a janela do Windows" ou Esc devolvem a original. Salvar e abrir se desligam em Configurações › Integrações. Programas abertos como administrador continuam com a janela deles.
- **Miniatura ao salvar uma imagem**: nos navegadores aparece a própria imagem, quando está no cache ou já sendo baixada; nos outros programas, a janela deles. Pare o mouse em cima para ver grande.
- **Configurações de cada grupo da barra lateral**: a engrenagem em Configurações › Barra lateral › Grupos muda só aquele grupo: altura das linhas, título, cartão, discos, celulares, limites e mais.
- **Acesso rápido do seu jeito**: só fixados, só frequentes ou tudo, com ordem, limites, árvore e a pasta de cima ao lado do nome.
- **A prévia da barra lateral nas Configurações é a barra de verdade**, e passar o mouse num grupo mostra qual parte ele é.
- **Clique do meio abre nova aba** também no visualizador, no Ctrl+T e na busca rápida.

## Prime Files 0.3.13

Explorador de arquivos para Windows, rápido, escrito em Rust.

### Novidades da 0.3.13

- **Reprodução automática repensada**: com ela ligada, clicar num vídeo ou som abre pausado, para selecionar, arrastar ou renomear sem ele começar a tocar. Andar pelos arquivos com as setas toca cada um sozinho, e quando um termina o próximo vídeo ou som da pasta começa.
- **Duplicar aba**: botão direito numa aba › Duplicar aba, ou Ctrl+Shift+K. A cópia abre na mesma pasta, logo ao lado (#70).
- **Coluna Criado** na vista Detalhes: botão direito no cabeçalho › Data de criação. "Criado" também pode ser a ordenação padrão, em Configurações (#67).
- **Arrastar abas entre painéis e janelas**, levando junto o terminal que estava aberto nela. Contribuição de EternalShade3D (PR #69).
- **Hora na coluna Modificado**: em Configurações, escolha entre só a data ou data e hora. Contribuição de EternalShade3D (PR #68).
- **Instalador em espanhol**, e o idioma escolhido no instalador vira o idioma do app na primeira instalação. Filtros da busca também em espanhol (carpeta:, archivo:, tamaño:, fecha:, extensión:, en:). Contribuição de FranciscoArias10 (PR #71).

## Prime Files 0.3.12

Explorador de arquivos para Windows, rápido, escrito em Rust.

### Novidades da 0.3.12

- **Analisar espaço**: veja o que ocupa um disco ou uma pasta, como no TreeSize. Pelo botão direito › Analisar espaço, ou Ctrl+Shift+S. Mostra as pastas em lista, blocos ou anéis, os maiores arquivos e o total por tipo, com filtro por nome e tamanho. Com a indexação instantânea ligada, o C: inteiro é lido em poucos segundos pela tabela do disco; sem ela, por uma leitura que é cerca de 9 vezes mais rápida que a comum.
- **Cancelar uma cópia no meio**, pelo botão Cancelar na barra de baixo. O aviso no fim diz quantos itens chegaram a ser copiados. Ao recortar, o que não foi movido volta para a área de transferência, e colar de novo termina o serviço.
- **Zoom no texto e no Markdown** da prévia, com títulos e blocos de código crescendo junto.
- Um botão na prévia liga e desliga a reprodução automática do próximo vídeo ou som.

### Correções da 0.3.12

- Salvar um texto na prévia não arrisca mais o arquivo: o novo conteúdo é gravado inteiro antes de substituir o antigo, mantendo permissões, data de criação e atributos. Se o arquivo mudou fora do Prime Files depois de aberto, ele não é sobrescrito e aparece um aviso.
- Salvar um texto mantém as quebras de linha que o arquivo tinha.
- Copiar ou mover para caminhos muito longos (mais de 260 caracteres) falhava.
- Um .psd ou .psb corrompido podia fechar o app.
- A busca de todo o computador responde mais rápido com muitos resultados: o tamanho e a data vêm do índice, sem reler cada arquivo do disco.
- Capas de pasta numa unidade de rede que não responde não travam mais os cliques.
- A barra de baixo gasta menos a cada quadro em pastas muito grandes.

## Prime Files 0.3.11

Explorador de arquivos para Windows, rápido, escrito em Rust.

### Novidades da 0.3.11

- **Celular e câmera por USB**: aparelhos ligados ao computador aparecem em Este Computador e abrem dentro do Prime Files. Dá para copiar, colar, excluir, renomear e criar pastas neles. No aparelho, Recortar copia: apague o original depois de colar.
- **Alt+duplo clique** abre as Propriedades do item.
- O visualizador lembra se estava aberto ou fechado.
- **Vídeo em tela cheia**: na prévia, na visualização rápida e na busca rápida, um botão no player (ou duplo clique no vídeo) leva o vídeo para a tela inteira. Espaço pausa, as setas andam 5 segundos e Esc volta.
- **Extração com porcentagem**: ao arrastar algo de dentro de um .zip, .7z ou .rar, a linha mostra quanto já foi extraído.
- **Converter com Filee**: com o [Filee](https://filee.sh) instalado, o botão direito num arquivo (ou Alt+C) manda a seleção para ele converter. Ideia de byKoro (PR #54).
- **Classificar por data de criação**, no botão direito › Classificar por (#67).

### Correções da 0.3.11

- Arrastar um item de dentro de um arquivo compactado para uma pasta travava a janela até a extração terminar. Agora a janela continua respondendo, e Esc cancela.
- Na busca rápida, Esc com um vídeo ou som aberto fechava a busca inteira; agora volta para a lista.
- A busca rápida às vezes não achava um arquivo recém-criado (um vídeo que acabou de ser renderizado, por exemplo) enquanto o disco estava ocupado.
- Depois de clicar, algumas ações demoravam a acontecer, principalmente com uma unidade de rede que não responde. A janela não espera mais pelo disco, inclusive com o terminal aberto, no campo de caminho e nos menus da prévia.
- Pastas com muitos arquivos ficam mais leves: a lista era copiada inteira a cada quadro desenhado (em uma pasta de 27 mil itens, cerca de 10 ms por quadro).
- Com um vídeo parado na prévia, o Prime Files continuava gastando CPU. Agora fica perto de zero. Tocando, cada quadro do vídeo é preparado só no tamanho em que aparece.
- Durante uma cópia feita pelo próprio app, a pasta era relida várias vezes por segundo, em todas as abas abertas nela; e com a janela atrás de outra, ela continuava conferindo as pastas no mesmo ritmo.
- Menos memória em pastas com muitos arquivos no modo ícones (em uma pasta de 23 mil itens, de 76 MB para 20 MB).
- A atualização automática reinstalava o 7-Zip pedindo permissão de administrador para quem tinha recusado; o instalador também acha o 7-Zip de 32 bits.
- Sem abas para reabrir, a primeira aba abre em Este Computador.
- Arquivos arrastados do WinRAR ou do 7-Zip às vezes chegavam vazios.
- "Fixar no Iniciar" não funcionava.
- No estilo Explorador, a árvore não segue mais a pasta aberta, como no Windows 11.
- Capas de pasta com a aba e a moldura amarelas de uma pasta de verdade.
- Botão direito com um menu já aberto agora abre o menu novo.
- Com o Prime Files como explorador padrão, uma pasta fixada na Jump List do ícone do Explorador abria no Explorador do Windows quando o Prime Files estava fechado (#60). Agora abre no Prime Files.
- A busca rápida podia deixar de ver arquivos novos depois de uma cópia ou extração muito grande, até reabrir o app. Agora ela percebe quando perdeu nomes e lê o disco de novo.
- Clicar numa pasta de rede que não responde mostra "Abrindo…" em vez de não mostrar nada.
- Com a janela minimizada, o Prime Files não confere mais as pastas abertas.
- Um vídeo tocando na prévia redesenhava a lista e a barra lateral a cada quadro. Agora só o player é redesenhado.
- A busca de todo o computador usa menos memória (cerca de 20 MB a menos num disco de 2,5 milhões de arquivos), e o modo ícones ocupa metade do que ocupava em pastas grandes.
- Arquivos de um celular arrastados do Explorador do Windows agora podem ser soltos numa pasta do Prime Files.
- Quando o celular recusava uma operação, o aviso não aparecia.
- "Abrir local do arquivo" do menu Iniciar, "Mostrar na pasta" do navegador e comandos parecidos agora selecionam o arquivo quando a pasta já está aberta no Prime Files (#56).

## Prime Files 0.3.10

Explorador de arquivos para Windows, rápido, escrito em Rust.

### Novidades da 0.3.10

- **Barra lateral do seu jeito**: em Configurações › Barra lateral, escolha um estilo pronto (Explorador, File Pilot, One Commander, Finder, Clássico ou Só ícones) e ajuste cada parte. Grupos novos: Recentes, Pastas pessoais, Discos e grupos de marcadores próprios, onde qualquer lugar entra. Arraste itens e grupos para reorganizar; a lista de grupos nas Configurações também se reordena arrastando.
- **Barra de comandos estilo Windows 11** (opcional): nova pasta, recortar, copiar, colar, renomear, excluir, desfazer e propriedades numa fileira embaixo do caminho.
- **Tamanho da seleção** na barra de baixo, somando também o conteúdo das pastas.
- **Dicas ao passar o mouse**: os botões mostram o que fazem e o atalho; arquivos e pastas mostram os detalhes do Windows (tipo, tamanho, data).
- **Atalhos de navegação**: Alt+← e Backspace voltam, Alt+→ avança, Alt+Enter abre as Propriedades (sem seleção, da pasta aberta).
- **Digitar para selecionar** como no Windows (opcional): as letras pulam para o item com aquele nome.
- **Lista de atalhos do Windows**: as pastas fixadas aparecem no botão direito do ícone do Prime Files na barra de tarefas.
- **Ícone da pasta nas abas** (opcional) e **miniaturas grandes de pasta** (opcional), com o conteúdo dela na capa.
- **Arrastar para o caminho**: solte arquivos sobre uma pasta do caminho no topo para mover ou copiar para lá.
- **Botão direito como no Explorador**: clicar ao lado do nome abre o menu da pasta; arrastar com o botão direito seleciona por retângulo e abre o menu no fim.
- **Prévia de pasta como a lista**: clique seleciona, duplo clique abre, retângulo de seleção, botão direito e os atalhos de copiar, colar e excluir.
- **Nova aba direto numa pasta** (opcional), em vez da caixa de busca; Ctrl+Shift+T continua abrindo a caixa (contribuição de EternalShade3D).
- **Visualizador com rolagem contínua** (opcional), fotos vizinhas carregadas antes e zoom sem listras (contribuição de sambukuper).
- **Busca rápida** com os nomes inteiros na grade de resultados.

### Correções da 0.3.10

- O Prime Files gastava de 10% a 20% da CPU com a janela aberta, mesmo parado. Agora fica perto de zero.
- Menos memória: o índice da busca do computador sai da memória depois de 5 minutos sem uso e ocupa menos espaço.
- Os menus do botão direito demoravam a abrir; os submenus do Windows agora só são lidos quando você abre cada um.
- A Lixeira e Este Computador da Área de Trabalho abriam no Explorador do Windows.
- Pastas da lista de atalhos piscavam no Explorador antes de abrir no Prime Files.
- "Mostrar na pasta" do navegador não selecionava o arquivo baixado.
- A barra lateral não destacava Este Computador, Lixeira e Rede quando abertos.
- A aba ativa ficava difícil de distinguir no tema claro e no escuro; agora tem uma linha de destaque.

### Novidades da 0.3.9

- **Desfazer e refazer tudo**: Ctrl+Z agora também desfaz renomear e criar pasta, além de excluir, mover e copiar. Ctrl+Y (ou Ctrl+Shift+Z) refaz o que foi desfeito, quantas vezes quiser. O botão direito mostra "Desfazer…" com o nome da ação e "Refazer".
- **Renomear vários de uma vez**: com vários itens selecionados, F2 (ou Renomear) abre uma janela com duas formas: um nome com número ("Viagem (1).jpg", "Viagem (2).jpg"…) ou trocar um texto em todos os nomes. Uma lista mostra cada nome antigo ao lado do novo antes de aplicar, e um Ctrl+Z desfaz tudo junto.
- **Vários itens na prévia de pasta**: Ctrl+clique e Shift+clique selecionam vários arquivos na lista do visualizador; arrastar um deles leva todos (para o Premiere, o Explorador, outra pasta).
- **Busca rápida de qualquer programa**: um atalho abre a busca do computador por cima do programa em que você está, como o Listary. Pode ser Ctrl, Shift ou Alt duas vezes, ou qualquer combinação que você gravar. Numa janela de abrir ou salvar arquivo, o que você escolher vai direto para ela; em qualquer outro lugar, o arquivo abre no programa dele e a pasta abre no Prime Files.
- **Janela de abrir do navegador mais completa**: quando o Prime Files escolhe o arquivo para um navegador, a barra de baixo tem o campo Nome (dá para digitar um nome ou caminho), os tipos de arquivo e os botões Abrir e Cancelar, como na janela do Windows.
- **Prévia na busca do Ctrl+T**: clicar num vídeo ou som toca ali mesmo, com linha do tempo e forma de onda clicáveis, e botões para abrir, mostrar na pasta ou copiar. O botão direito num resultado abre o menu do Windows.
- **Tela de boas-vindas nova**: sete passos curtos (aparência, janela, pastas, mídia, Windows, busca e um resumo), com uma prévia ao lado que mostra cada escolha antes de você chegar à janela. Ela volta por Configurações › Sobre.
- **Configurações numa coluna só**: todas as seções numa página que rola, com a lista ao lado para pular entre elas. Prévias do layout, do modo compacto, do menu do botão direito e dos sons no hover.
- **Mais cores de destaque**: 14 cores prontas e uma personalizada, com seletor e código #hex.
- **O botão do meio leva para a aba nova** por padrão (dá para voltar ao jeito antigo em Configurações).
- **Abre mais rápido**: menos trabalho de placa de vídeo e de fontes ao abrir a janela.
- **Busca do computador mais rápida** a cada tecla digitada.

### Correções da 0.3.9

- O campo de renomear ficava torto em relação ao nome; agora é uma caixa centralizada na linha e, nos ícones, centrada embaixo da miniatura.
- O vídeo aberto com Espaço agora ocupa o maior tamanho possível no formato dele e acompanha o tamanho da janela.
- Zoom do visualizador: num PDF, aproximar com Ctrl+roda não joga mais a leitura de volta para o topo, e algumas imagens que não respondiam à roda agora aproximam.
- Desfazer uma cópia com Ctrl+Z agora manda as cópias para a Lixeira.
- Com o menu do botão direito aberto, cliques e a roda do mouse atravessavam para os arquivos atrás dele; agora só fecham o menu. Clicar no X com o menu aberto fecha a janela.
- "Abrir local do arquivo" em atalhos (.lnk) abre a pasta do arquivo de verdade.

## Prime Files 0.3.8

### Novidades da 0.3.8

- **Busca do Ctrl+T com miniaturas**: os resultados mostram o ícone do Windows, a miniatura de fotos e vídeos e a forma de onda dos sons. Ctrl+roda (ou os botões − e + da caixa) muda o tamanho, de uma lista de ícones pequenos até uma grade de miniaturas grandes; o tamanho fica guardado. Com a busca vazia, a caixa continua como antes, só com as abas.
- **Vídeos .mov de editores no visualizador**: ProRes, QuickTime Animation e Motion JPEG, que o Windows não abre, passam a tocar no visualizador quando o FFmpeg está instalado (o Prime Files faz uma cópia leve só para a prévia, guardada para a próxima vez). Vídeos com transparência aparecem sobre um xadrez, como nos editores.
- **Tags mais fáceis**: arraste arquivos e pastas sobre uma tag da barra lateral para marcá-los; solte sobre "Tags" ou no "+" para criar uma tag já com eles. Alt+1 a Alt+7 põem ou tiram as primeiras tags da seleção, e Alt+0 tira todas. Na lista de uma tag, o botão direito tem "Remover desta tag". O grupo de tags pode sair da barra lateral em Configurações › Geral › Layout.
- **Favoritos separados**: os arquivos adicionados aos Favoritos do Windows ficam num grupo próprio na barra lateral, longe das pastas fixadas; um clique abre o arquivo.
- **Colar seleciona o que chegou**: depois de colar ou soltar arquivos numa pasta, eles já aparecem selecionados.
- **Recortado fica apagado**: o ícone de um item recortado fica transparente até você colar, como no Explorador.
- **Ctrl+Z desfaz mover**: recortar e colar, ou arrastar para outra pasta, pode ser desfeito com Ctrl+Z ou com "Desfazer mover" no menu.
- **Setas na faixa de abas**: com muitas abas, setas nas pontas rolam a faixa.
- **Configurações com tela inicial**: a seção Geral abre com o Prime Files e o estado da atualização, ajustes rápidos com figuras (tema, cor de destaque, explorador padrão) e um atalho para cada seção.

### Correções da 0.3.8

- Com "Igual ao Windows", trocar entre claro e escuro no Windows agora muda o Prime Files na hora, sem reiniciar.
- O menu de uma pasta fixada no Acesso rápido mostrava "Fixar no Acesso rápido" de novo; agora mostra "Desafixar". O mesmo para "Remover dos Favoritos".
- Adicionar aos Favoritos ou fixar uma pasta demorava cerca de 15 segundos para aparecer na barra lateral; agora aparece na hora.
- A miniatura de uma imagem recém-movida podia ficar parada por vários segundos.

### Novidades da 0.3.7

- **Lixeira dentro do Prime Files**: a Lixeira abre aqui, com o nome original e a data de cada item. Botão direito: Restaurar, Excluir para sempre ou Esvaziar a Lixeira.
- **OneDrive e outras nuvens**: cada arquivo de uma pasta sincronizada mostra se está só online (nuvem), neste dispositivo (check verde) ou sempre mantido aqui (check cheio), como no Explorador. Pastas no Google Drive para computador agora também se atualizam sozinhas.
- **Caminho como no File Pilot**: depois de subir de pasta, as pastas de baixo continuam no caminho, mais claras, para voltar com um clique. Um clique no espaço livre da barra (ou Ctrl+L / Alt+D) abre o endereço completo, já selecionado para copiar.
- **Trocar a visualização pela roda do mouse**: a roda sobre o botão de visualização da barra de baixo passa por Detalhes, Árvore, Lista e Ícones, sem precisar do Ctrl.
- **Renomear com clique lento**: clicar de novo no nome de um item já selecionado renomeia, como no Windows. "Nova pasta" já abre a pasta nova selecionada e com o nome para digitar.
- **Menu clássico do Windows** (opcional, em Configurações › Menu do botão direito): o botão direito abre direto o menu antigo, com Renomear, Copiar e Colar escritos.
- **Ctrl+W na última aba** fecha a janela.
- **Clique do meio** em Este Computador, Rede e Lixeira abre numa aba nova.
- **Húngaro** entre os idiomas.
- **Progresso da cópia**: colar arquivos grandes mostra a porcentagem na barra de baixo e ao lado do arquivo, e o arquivo só abre quando a cópia termina.
- **Várias janelas**: arraste uma aba para fora da janela e ela abre numa janela própria, onde você soltar (a aba arrastada acompanha o mouse por cima de tudo, até em outro monitor). Pastas enviadas por outros programas (Premiere, navegador, Listary) abrem como aba nova na última janela em que você mexeu.
- **O Prime Files lembra o tamanho e a posição da janela**, inclusive maximizada e no segundo monitor, e a largura da barra lateral e do visualizador.
- **"Este Computador" no caminho virou um ícone de computador**, como no Explorador.
- **Configurações mais fáceis de usar**: barra de rolagem, cada seção abre no topo, conteúdo centralizado, e em janela estreita as seções quebram em linhas em vez de sumir na borda.

### Correções da 0.3.7

- No Windows 10, os botões de minimizar, maximizar e fechar e os controles do player apareciam como quadradinhos.
- Copiar ou recortar no Prime Files e colar na Área de Trabalho ou no Explorador não funcionava. Agora funciona nos dois sentidos, e recortar no Explorador e colar aqui move os arquivos (contribuição de FelyxArk).
- Arquivos .zip e .rar abriam na "pasta compactada" do Explorador, que chamava arquivos grandes de corrompidos, em vez do programa escolhido no Windows (WinRAR, 7-Zip…). Agora todo arquivo abre no programa padrão dele.
- Imagens às vezes apareciam borradas no visualizador até passar de 100% de zoom, e na visualização rápida (Espaço).
- "Fixar no Acesso rápido" e "Fixar em Iniciar" pelo menu não tinham efeito.
- Com o Prime Files como explorador padrão, pastas fixadas na lista de atalhos do Explorador (botão direito no ícone da barra de tarefas) abriam no Explorador.
- O menu do botão direito não fechava ao clicar em outra janela.
- O volume do Mixer do Windows começava em 100% por um instante a cada som, e o volume do visualizador voltava a 100% ao reabrir o Prime Files.
- Em Configurações › Modo compacto, as opções do modo só apareciam com ele ligado.
- O interruptor "Menu clássico do Windows" não ligava.
- Na tela de Configurações, os botões de "O que esconder" se sobrepunham em algumas larguras.

### Correções da 0.3.6

- Em Configurações, a lista de idiomas passava da borda do cartão e deixava um espaço vazio embaixo. Agora as opções quebram de linha dentro do cartão, em qualquer largura da janela.

### Novidades da 0.3.5

- **Busca no Ctrl+T, como no Zen**: Ctrl+T (ou o botão "+") abre uma caixa no topo da janela. Ela lista as abas abertas, para ir direto a uma delas, e encontra qualquer arquivo ou pasta do computador pelo nome. Enter ou clique abre o resultado numa aba nova (um arquivo abre a pasta dele, já selecionado), e dá para arrastar o resultado para outro programa. Com a caixa vazia, Enter abre uma aba normal.
- **Menu do botão direito do seu jeito**: em Configurações › Menu do botão direito, escolha os ícones do topo e os itens do menu, mude a ordem com as setas ou comece por um estilo (Minimalista, Padrão, Completo). Os itens do Windows podem sair do menu de uma vez, ou um por um com o botão direito em cima deles.
- **Copiar como caminho**: ícone no topo do menu, item na lista e Ctrl+Shift+C.
- **Botão do meio abre nova aba**: numa pasta, num arquivo ou num lugar da barra lateral. A aba abre ao fundo, como num navegador (dá para mudar em Configurações › Geral). "Abrir em nova aba" também está no menu.
- **Desfazer exclusão**: Ctrl+Z, ou "Desfazer exclusão" no menu da pasta, devolve da Lixeira o que foi excluído por último.
- **Árabe** entre os idiomas, com o texto na ordem certa, da direita para a esquerda.
- **Barra lateral em cima ou embaixo, reorganizada**: os lugares ficam em colunas por grupo, e a roda do mouse rola a faixa de lado.
- **Propriedades** pode ir para o menu ou para os ícones do topo.

### Correções da 0.3.5

- Pastas criadas com `mklink` (links de pasta e junções) abriam no Explorador do Windows. Agora abrem no Prime Files como qualquer pasta.
- Com muitas abas, elas passavam por baixo dos botões de minimizar, maximizar e fechar. Agora a faixa de abas encolhe, rola e mostra sempre a aba atual.
- O volume definido no Mixer de Volume do Windows voltava a 100% a cada abertura. Agora o Prime Files lembra dele, e o volume do visualizador é o mesmo em todas as abas.
- O ícone do Explorador fixado na barra de tarefas ainda abria o Explorador com o Prime Files como explorador padrão. Agora abre o Prime Files.
- Nomes em árabe apareciam com as letras invertidas ou como quadradinhos.
- Uma linha já selecionada pode ser arrastada por qualquer coluna, não só pelo nome.

### Novidades da 0.3.3

- **Fotos nítidas no visualizador**: a imagem agora é lida do próprio arquivo, no tamanho do painel e na orientação em que a foto foi tirada. Antes vinha da miniatura guardada pelo Windows, que deixava fotos nítidas borradas e em blocos.
- **Painéis em qualquer lado**: a barra lateral, o visualizador e o terminal podem ficar à esquerda, à direita, em cima ou embaixo da lista (Configurações › Geral › Layout). Arraste a borda para mudar o tamanho; puxada até o fim, ela esconde o painel, e a borda de um painel escondido o traz de volta.
- **Escolher o que abre na borda**: puxe qualquer borda livre da lista e aparece uma bolha para cada coisa que pode abrir ali (nova divisão, barra lateral, visualizador, terminal). Deslize ao longo da borda para escolher e solte; Esc cancela.
- **Abas verticais** (opcional), numa coluna que vira só ícones quando fica estreita.
- **Tags**: marque arquivos e pastas pelo menu do botão direito (Tags). As tags aparecem na barra lateral, e um clique lista tudo que tem aquela tag; renomear, mudar a cor e excluir pelo botão direito.
- **Rede dentro do Prime Files**: Rede mostra os computadores, as unidades mapeadas e os locais adicionados; `\\servidor` lista os compartilhamentos, e um compartilhamento que pede login abre a janela de credenciais do Windows. "Adicionar local de rede" aceita caminhos `\\servidor\pasta`, `smb://` e WebDAV.
- **Mais formatos no visualizador**: Word, OpenDocument e RTF formatados; .doc, .ppt e .xls pelo leitor do próprio Windows; Photoshop (PSD/PSB); Illustrator; miniatura do Affinity; resumo de projetos do Premiere e do After Effects, com a mídia que está faltando; SVG.
- **Editar Markdown**: arquivos `.md` podem ser editados no visualizador e salvos com Ctrl+S.

### Correções da 0.3.4

- Uma aba nova podia abrir na pasta de onde o Prime Files tinha sido iniciado. Agora abre sempre na sua pasta de usuário.

### Correções da 0.3.3

- No visualizador de PDF, sobrava um vão enorme entre as páginas. Agora cada página ocupa só a própria altura.

### Novidades da 0.3.2

- **Tela de boas-vindas**: no primeiro uso (e quando você quiser, em Configurações › Sobre), quatro passos para escolher idioma e tema, deixar o Prime Files como explorador padrão, iniciar com o Windows e ligar as integrações.
- **Arquivo em destaque**: quando outro programa pede para mostrar um arquivo (Premiere em "Revelar no Explorador", o navegador em "Mostrar na pasta" depois de baixar, o menu Iniciar em "Abrir local do arquivo"), a pasta abre no Prime Files com o arquivo selecionado e piscando na cor de destaque.
- **Iniciar com o Windows**: abre minimizado ao entrar no Windows, para que esses pedidos caiam no Prime Files mesmo antes de você abri-lo.
- **"Mostrar na pasta" pode ser desligado** em Configurações › Integração com o Windows, se você preferir que esses programas abram o Explorador.
- **Espaço abre a visualização rápida**: com um arquivo ou pasta selecionado, aperte Espaço para vê-lo grande por cima da janela, no modo normal e no compacto. As setas passam para o próximo, Enter abre, e Espaço, Esc ou um clique fora fecham.
- **Botões laterais do mouse** voltam e avançam de pasta, como no Explorador e no navegador.
- **Busca em todo o computador com filtros**: `ext:wav`, `tipo:som` (também imagem, vídeo, documento, compactado, código, programa, projeto, pasta), `tamanho:>10mb` (ou `<1gb`, `10mb..1gb`, `vazio`, `grande`), `data:hoje` (ou `ontem`, `semana`, `<7d`, `>2a`, `2026-10`, `05/11/2026`), `em:.` (a pasta aberta), `em:C:\Projetos` ou `em:sfx`, e `pasta:` / `arquivo:`. Um `-` na frente exclui (`-ext:tmp`, `-backup`) e aspas buscam a frase inteira. A barra mostra o que foi entendido, quanto a busca levou e a idade do índice.
- **Resultados melhores**: nome igual e começo de nome primeiro, depois palavra dentro do nome; entre os iguais, os modificados há pouco sobem e as pastas do sistema (Windows, Arquivos de Programas, AppData) descem. Se quase nada bate, aparecem até 50 nomes parecidos, com as letras na ordem.
- **Arquivos novos aparecem na busca na hora**: o Prime Files acompanha o que é criado ou renomeado nos discos enquanto está aberto, então a busca no computador acha um arquivo salvo um segundo antes. A varredura completa passou a rodar no máximo a cada 6 horas.
- A busca ficou mais rápida (cerca de duas vezes numa tabela de 2 milhões de nomes), e a lista não pisca mais em branco enquanto você digita.
- **Indexação instantânea (opcional)**: em Configurações › Busca › Indexação instantânea › Ativar, o Prime Files instala um pequeno serviço do Windows (pede permissão de administrador uma vez) que lê a tabela dos discos NTFS como o Everything faz. O índice do computador fica pronto em segundos em vez de minutos, também depois de reiniciar, e é relido a cada 30 minutos. O serviço só lê, só responde ao seu usuário e mostra as pastas de outros usuários do PC apenas pelo nome. Desativar remove o serviço, e desinstalar o Prime Files também.
- **A primeira indexação não recomeça do zero**: ela é salva a cada 30 segundos e a cada disco terminado. Se o Prime Files fechar no meio (uma atualização, um reinício), na próxima abertura a busca já responde com o que foi indexado e a indexação continua por trás. A leitura das pastas também ficou mais rápida, com mais pastas lidas ao mesmo tempo.

- **Tela de boas-vindas mais completa**: agora em cinco passos, com a cor de destaque, um passo novo para como você vê os arquivos (itens ocultos, modo compacto, sons ao passar o mouse, forma de onda nos ícones), atualizações automáticas, indexação instantânea e um resumo de todas as escolhas.

### Correções da 0.3.2

- **A pasta aberta agora acompanha o disco**: um arquivo salvo, baixado, apagado ou renomeado por outro programa aparece (ou some) na hora, sem precisar apertar F5; tamanho e data de arquivos alterados também se atualizam. Vale também para as pastas abertas na vista Árvore.
- Arquivos de texto e Markdown (`.md`) apareciam em branco no visualizador lateral. Agora aparecem, com o Markdown formatado também quando vem de uma busca.

### Novidades da 0.3.1

- **Atalhos configuráveis**: em Configurações › Atalhos, clique na tecla de qualquer comando e aperte a combinação nova (Esc desiste). Dá para remover um atalho, voltar um ou todos ao padrão, e um atalho que já era de outro comando sai dele com aviso. Vale na hora, e os menus mostram as teclas novas.
- **Abrir a pasta em outro programa**: botão na barra de cima (e no menu do botão direito) para abrir a pasta no Prompt de Comando, no PowerShell, no Windows Terminal (se instalado) ou no Explorador do Windows. Cada um pode ganhar um atalho.
- **Menu de zoom ao usar Ctrl + roda**: o menu com o controle deslizante aparece enquanto você muda o zoom e some sozinho logo depois.
- **Progresso do som tocado pelo mouse**: a forma de onda do arquivo vai ganhando a cor de destaque conforme o som avança, como na linha do tempo do visualizador; nas vistas sem forma de onda, uma linha embaixo do item mostra o mesmo.

### Novidades da 0.3.0

- **Busca em todo o computador**, no estilo do Everything: clique na lupa da barra de baixo (ou Ctrl+E) e digite qualquer parte do nome. Os nomes de todas as unidades fixas ficam num índice guardado no próprio computador, então a resposta vem enquanto você digita. Vários termos filtram juntos, `*` e `?` funcionam, e um termo com `\` procura no caminho. A primeira indexação de um disco grande leva alguns minutos (dá para buscar enquanto ela anda); depois o índice abre na hora e se atualiza sozinho em segundo plano, no máximo uma vez por hora, ou em Configurações › Busca › Reindexar agora.
- **Ouvir sons passando o mouse**: deixe o mouse parado sobre um arquivo de áudio na lista e ele toca; tirar o mouse para. Liga/desliga e o tempo de espera ficam em Configurações › Mídia.
- **Armazenamento das unidades**: Este Computador mostra cada unidade com uma barra do espaço usado e "livres de total" (vermelha acima de 90%), e a barra lateral mostra uma barrinha ao lado de C:, D: e das outras unidades.
- **Configurações redesenhadas**: seções com ícone e descrição, campo para buscar qualquer configuração, interruptores no lugar de "Sim/Não", botão para voltar cada opção ao padrão, e uma tela que se reorganiza quando a janela é estreita.
- **Mais idiomas**: além de português, inglês e espanhol, agora francês, alemão, italiano, russo, japonês e chinês simplificado. "Automático" segue o formato regional do Windows.
- **Terminal embutido** (Ctrl+' ou o ícone na barra de baixo), com várias abas; enquanto você não digita nada, ele acompanha a pasta aberta.
- **Forma de onda nos ícones** de arquivos de áudio (opcional), também na grade do visualizador.
- **Este Computador abre dentro do Prime Files**, e a barra de cima ganhou o botão de subir (↑, ou Alt+↑) ao lado de voltar, avançar e atualizar.
- **Tocar ao abrir no visualizador** (opcional) e integração opcional com o **Listary**.

### Correções da 0.3.0

- A roda do mouse rolava a lista por baixo das barras do modo compacto (barra lateral, visualizador) em vez da própria barra, também com a tela dividida.

### Correções da 0.2.1

- O Prime Files não abre mais uma janela de console (com o log) ao lado da janela do programa.
- No visualizador, o resumo das pastas e as mensagens não saem mais uma letra por linha; imagens e vídeos cabem no painel a 100%, e arrastar com o botão da roda move o que está ampliado.

### Novidades da 0.2.0

- **Atualização automática**: o Prime Files procura uma versão nova ao abrir, baixa em segundo plano, confere o instalador pelo `SHA256SUMS.txt` e instala quando você fecha o programa. Em Configurações › Sobre dá para procurar na hora, instalar na hora (o programa reabre sozinho) ou desligar.
- **Ícone próprio** no programa, na barra de tarefas, nos atalhos, no instalador e na lista de aplicativos instalados.
- O Windows mostra "Prime Files" como nome e versão do programa (Gerenciador de Tarefas, Propriedades).

Quem tem a 0.2.0 ou mais nova recebe esta sozinho. Quem tem a 0.1.0 precisa instalar esta à mão uma vez (a 0.1.0 ainda não se atualizava); daqui para frente as versões chegam sozinhas.

### Instalar

Baixe **PrimeFiles-Setup-0.3.10.exe** abaixo e execute. A instalação é só para o seu usuário e não pede administrador. O instalador baixa o que faltar:

- o **Visual C++ Runtime** da Microsoft, se o computador não tiver;
- o **7-Zip**, se você marcar a opção (para ver .rar, .7z e .iso no visualizador);
- no Windows edição "N", ativa o **Media Feature Pack**, sem o qual o programa não abre.

O instalador não é assinado digitalmente, então o Windows pode mostrar "O Windows protegeu o computador". Clique em **Mais informações → Executar assim mesmo**. O `SHA256SUMS.txt` traz o hash para conferir o arquivo.

Requer Windows 10 (versão 1903) ou mais novo, 64 bits.
