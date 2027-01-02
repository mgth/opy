# OPY : guide technique

*[English version](GUIDE.md)*

OPY enregistre du son spatial sans perte : canaux
fixes, objets mobiles et composantes ambisoniques, avec leurs mouvements, leurs langues et
leurs présentations.

- La **partie 1** explique le format en quelques minutes.
- La **partie 2** donne tout ce qu'il faut pour écrire un décodeur, et la **partie 3** ce qu'un
  encodeur y ajoute.
- La **partie 4** dit comment tester une implémentation.

Ce guide décrit la version 1, au 28 décembre 2026. Le texte de référence est
[BITSTREAM.md](BITSTREAM.md) (en anglais) : en cas de désaccord, c'est lui qui a raison. Une
version suivante pourra ne pas lire les fichiers de celle-ci, et le numéro augmente chaque fois que cela
arrive, sauf pour un nouveau niveau (2.11). Les fichiers de version 0, ceux des brouillons jusqu'au 25 décembre 2026, sont refusés pour leur
version et doivent être réencodés.

Les noms de champs et de blocs restent en anglais, comme dans le format.

---

# Partie 1. Le format en bref

## 1.1 Ce que contient un flux

Un **élément** est un signal mono d'échantillons de 24 bits : un canal de haut-parleur, un objet
ou une composante ambisonique. Un flux en a de 1 à 255. Ils ne sont jamais mélangés entre eux :
un moteur de rendu séparé en fait des signaux de haut-parleurs ou de casque. Aucun moteur de
rendu ne fait partie du format pour l'instant.

```
fichier  "OPY1" | HEAD | PROGRAMME | SOURCE… | UNIT 0 | UNIT 1 | UNIT 2 | …
                   │       │                     │
                   │       │                     └─ environ une demi-seconde de chaque élément, se décode seule
                   │       └─ noms, langues, présentations, sonie, grilles
                   └─ fréquence, tailles, nombre d'éléments, filtres, niveau

UNIT     position, durée | AUDIO × nombre d'éléments | MOTION | CURVES | SOURCE… | DIGEST | crc32
```

| Bloc | Rôle | Décodeur d'échantillons | Lecteur simple |
|---|---|---|---|
| HEAD | paramètres de codage | lit | lit |
| PROGRAMME | description des éléments et des présentations | saute | lit |
| UNIT | conteneur d'une tranche de temps | lit | lit |
| AUDIO | échantillons d'un élément | lit | lit |
| MOTION | position, gain, taille… en sauts et rampes linéaires | saute | lit |
| CURVES | trajectoires lisses facultatives, qui remplacent des rampes | saute | saute |
| SOURCE | métadonnées du format d'origine, en octets opaques | saute | saute |
| DIGEST | crc32 des échantillons décodés | s'il vérifie | s'il vérifie |

## 1.2 Les idées directrices

- **Chaque unité se suffit.** Tout l'état du décodeur est remis à zéro au début d'une unité, et
  MOTION redonne toutes les valeurs en vigueur. Pour se déplacer, on saute à une unité et on la
  décode.
- **Tout est entier.** Deux décodeurs corrects donnent les mêmes bits. Seule la conversion finale
  d'un gain en dB utilise des réels.
- **L'inconnu peut se sauter.** Chaque bloc a un type et une longueur. Un décodeur saute un type
  inconnu *pair* et refuse un type inconnu *impair*. Les enregistrements ont aussi une longueur,
  ce qui permet d'ajouter des champs à leur fin.
- **Une unité appartient à son en-tête.** Ses contrôles partent des octets de HEAD : une unité
  collée derrière l'en-tête d'un autre flux est refusée, au lieu d'être mal décodée.
- **Les métadonnées gardent les codes de leur source.** Une position est enregistrée comme
  l'entier d'origine et son dénominateur : rien n'est arrondi.

## 1.3 Comment un échantillon est codé

```
           autres éléments, même instant    32 échantillons passés   0 à 4 filtres adaptatifs
                      │                           │                       │
                      ▼                           ▼                       ▼
prédiction P =   mélange pondéré     +    prédiction linéaire  +    corrections LMS
                                                                          │
x − P, en multiples de 2^step ──► symbole + bits bruts ──► codeur rANS, à tables fixes
```

Le *step* est le nombre de bits de poids faible à zéro, suivi tous les 160 échantillons : beaucoup
de sources utilisent moins de 24 bits. Chacun de ces morceaux indique aussi une *loi*, qui choisit
la table servant à le coder. Les valeurs codées se lisent sans aucune prédiction : un décodeur peut donc toutes les
lire d'abord. Les coefficients changent tous les B échantillons, en général 100 ms.

Sur 42 extraits de deux minutes tirés de 14 films, le projet a mesuré 15,6 % de moins que FLAC -8
appliqué à chaque élément, 16,7 % de moins avec trois filtres adaptatifs, et 10,6 % de moins sans
prédiction entre éléments (REQUIREMENTS.md, LL-M). C'était avec un codage antérieur des résidus. Lors d'un
essai ultérieur, sur 42 fenêtres de 20 s tirées de 14 films, le codage actuel fait 0,13 % de moins que
celui-là, et se décode 2 à 3 fois plus vite sans filtres adaptatifs (PROPOSALS.md, B-13).

---

# Partie 2. Écrire un décodeur

**Invalide** veut dire : s'arrêter avec une erreur et ne pas donner l'unité concernée. Un décodeur
ne contrôle que les blocs qu'il lit. La section 2.12 donne la seule exception, pour les lecteurs
qui continuent après un dommage.

## 2.1 Conventions

- Des entiers signés de 64 bits suffisent, sauf là où un débordement circulaire est indiqué.
- `>>` est un décalage arithmétique (vers moins l'infini). `/` tronque vers zéro. `floor(a / b)` est
  une seule opération exacte, arrondie vers moins l'infini.
- `clamp(v, a, b)` inclut les deux bornes. `bitlen(v)` est le nombre de bits sans les zéros de
  tête, et `bitlen(0)` = 0.

| Type | Codage |
|---|---|
| `u8` `u16` `u32` | taille fixe, petit-boutiste |
| `uv` | non signé, 7 bits par octet, groupe de poids faible en premier, bit 7 à 1 sur tous les octets sauf le dernier. 9 octets au plus, au-delà c'est invalide. Les groupes de tête nuls sont permis : `80 00` vaut 0 |
| `sv` | v signé, écrit comme le `uv` de 2v si v ≥ 0, de −2v − 1 sinon |
| `str` | nombre d'octets en `uv`, puis UTF-8. Tout autre contenu est invalide |

| Contrôle | Définition | De « 123456789 » |
|---|---|---|
| `crc16` | polynôme 0x1021, valeur initiale 0xFFFF, bit de poids fort en premier, sans réflexion ni XOR final | 0x29B1 |
| `crc16 from s` | le même, avec s comme valeur initiale | |
| `crc32` | IEEE 802.3, réfléchi, valeur initiale et XOR final 0xFFFFFFFF (celui de zlib) | 0xCBF43926 |

Un champ ou une structure qui ne tient pas dans ce qui le contient est invalide.

## 2.2 Blocs

Le fichier est `4F 50 59 31` (« OPY1 »), puis des blocs :

| Champ | Type | |
|---|---|---|
| type | uv | |
| length | uv | octets du contenu |
| payload | octets | le contenu |
| check | u16, ou u32 pour une UNIT | couvre type, length et payload |

La valeur de départ du contrôle dépend de l'endroit où se trouve le bloc :

| Bloc | Contrôle |
|---|---|
| HEAD, PROGRAMME, SOURCE et blocs sautés, hors des unités | `crc16` |
| UNIT | `crc32(H ‖ type ‖ length ‖ payload)`, H étant défini en 2.3 |
| tout bloc dans une UNIT | `crc16 from fields_check`, voir 2.4 |

| Type | Nom | Où |
|---|---|---|
| 1 | HEAD | premier bloc du fichier, une fois |
| 2 | PROGRAMME | au plus une fois, entre HEAD et la première UNIT |
| 3 | UNIT | fichier |
| 5 | AUDIO | UNIT, exactement une fois par élément |
| 4 | MOTION | UNIT, au plus une fois, après tous les AUDIO |
| 6 | CURVES | UNIT, au plus une fois, après MOTION, qui est alors obligatoire |
| 10 | SOURCE | entre HEAD et la première UNIT, ou dans une UNIT après tous les AUDIO |
| 14 | DIGEST | UNIT, au plus une fois, après tous les AUDIO |
| 16 | GAINS | UNIT, au plus une fois, après tous les AUDIO ; gains pour qui veut moins d'écart entre fort et faible (section 9a de BITSTREAM.md) : un lecteur qui ne les propose pas ignore ce qu'il contient |

- Après HEAD, sauter un type inconnu pair où qu'il soit. Un type inconnu impair est invalide.
- Un type connu mal placé, ou présent trop de fois, est invalide.
- Un contrôle faux est invalide, quel que soit le type. Un décodeur qui saute à une unité plus
  lointaine n'a pas à vérifier les blocs qu'il passe.
- Ignorer les octets qui restent à la fin d'un contenu après les champs connus. UNIT, AUDIO et
  SOURCE font exception : leur contenu va jusqu'au bout.

## 2.3 HEAD

| Champ | Type | Permis | |
|---|---|---|---|
| version | u8 | 1 | |
| tools | uv | bit 0 seulement | bit 0 : la prédiction entre éléments est utilisée |
| sample_rate | uv | 8000 à 192000 | Hz |
| bit_depth | uv | 24 | |
| unit_size | uv | 1 à 960000 | **U**, maximum d'échantillons dans une unité |
| block_size | uv | 64 à 65536 | **B**, échantillons par bloc de prédiction |
| step_size | uv | 160 | |
| total | uv | 0 à 2^40 | **N**, échantillons par élément dans le fichier ; 0 : non indiqué |
| largest_unit | uv | tout | octets du plus grand bloc UNIT entier ; 0 : non indiqué |
| elements | uv | 1 à 255 | **M** |
| coding_group | uv × M | 0 à M − 1 | un élément ne peut se référer qu'à ceux de son groupe |
| stages | uv | 0 à 4 | nombre de filtres adaptatifs |
| taps, rate | (uv, uv) × stages | 1 à 1024, 1 à 65535 | |
| level | uv | 0 à 3 | voir 2.11 ; 0 : aucun. Si le contenu finit avant : 0 |

Toute autre valeur est invalide. Un décodeur construit sans la prédiction entre éléments lit
`tools` juste après `version`, et refuse le flux avec une erreur particulière si le bit 0 est à 1.
Le `check` de HEAD passe avant les deux : un HEAD abîmé est signalé comme abîmé.
Un bloc UNIT plus grand qu'un `largest_unit` indiqué est invalide.

**H** est le contenu de HEAD tel qu'il est écrit, sans les octets de `total` ni de `largest_unit`,
et avec les éventuels champs inconnus de la fin. Il faut prendre les octets, pas les valeurs :
`80 00` et `00` donnent des H différents.

Valeurs usuelles à 48 kHz : U = 24000 (une demi-seconde), B = 4800 (100 ms).

## 2.4 UNIT

| Champ | Type | |
|---|---|---|
| index | uv | numéro de l'unité |
| start | uv | position de son premier échantillon dans le flux |
| count | uv | **K**, échantillons de cette unité : 1 à U |
| step_phase | uv | **F**, 0 à 159 |
| fields_check | u16 | `crc16 from crc16(H)` des quatre champs ci-dessus, tels qu'écrits |
| blocs | | tous les AUDIO, puis MOTION, CURVES, SOURCE et DIGEST selon les règles de 2.2 |

- `start + count` vaut au plus 2^40. Un `fields_check` faux est invalide même si `check` est juste.
- **Dans un fichier**, `index` et `start` partent de 0, `index` augmente de un, et chaque unité
  commence où finit la précédente. Si N ≠ 0, la somme des `count` vaut exactement N : une unité
  qui va au-delà est invalide, et un fichier qui finit avant l'est aussi, mais ses unités restent
  valides. Si N = 0, le fichier finit après une unité entière et en a au moins une. Dans un conteneur, une piste peut
  commencer, sauter et finir n'importe où (2.14).
- Les blocs AUDIO sont dans l'**ordre de décodage**, qui peut changer d'une unité à l'autre.
- Pour ne jouer que certains éléments, sauter les groupes de codage qui n'en contiennent aucun et,
  dans un groupe, les blocs après le dernier élément utile. Si le bit 0 de `tools` est à 0, sauter
  tout élément inutile. Les données d'un bloc sauté ne sont pas examinées.

## 2.5 AUDIO

Le contenu est l'indice de l'élément (`uv`, 0 à M − 1), puis des données codées jusqu'au bout. Il
donne K échantillons signés de 24 bits, x[0] … x[K−1]. Tous les états ci-dessous sont remis à zéro
pour chaque bloc AUDIO.

Des données codées vides donnent du silence. Sinon, on trouve la longueur de la première partie en octets
(`uv`, plus qu'il n'y en a est invalide), la première partie, puis la seconde, qui est tout le reste :

```
première partie, décodeur binaire :    les steps de tous les morceaux
                                       la loi de chaque morceau dont le step n'est pas -1
                                       les coefficients de chaque bloc de prédiction qui en a
seconde partie, décodeur à tables :    une valeur v par échantillon de ces morceaux

pour chaque bloc de prédiction, pour chaque échantillon :
    prédire, changer v en échantillon, mettre à jour les filtres
```

Les valeurs ne demandent aucune prédiction : les lire avant, ou au fur et à mesure. Si tous les steps valent −1,
tous les échantillons sont nuls et rien d'autre n'est lu.

### Décodeur binaire

Il lit la première partie. `code` et `range` sont des entiers non signés de 32 bits, circulaires. Au-delà de la
fin de cette partie, lire des octets nuls. Une première partie vide est permise. Des octets en trop n'y sont pas
une erreur.

```
début :   range = 0xFFFFFFFF;  code = 4 octets suivants, le premier au poids fort

renorm:   while range < 2^24:  range = range << 8;  code = (code << 8) | octet suivant

bit(P):   m = (range >> 16) * P                  # P / 65536 est la probabilité d'un 1
          if code < m:  range = m;                 b = 1
          else:         code -= m;  range -= m;    b = 0
          renorm;  return b

raw(n):   range = range >> n                     # 1 <= n <= 16
          v = min(code / range, 2^n - 1);  code -= v * range
          renorm;  return v
```

### Modèles adaptatifs

Un modèle est une paire (a, b) de probabilités de 16 bits, toutes deux à 32768 au départ sauf
indication contraire.

```
value(m)      = (a + b) >> 1
update(m, 1):   v = v + ((65535 - v) >> r)       # r = 4 pour a, r = 7 pour b
update(m, 0):   v = v - (v >> r)

abit(m):      b = bit(clamp(value(m), 48, 65488));  update(m, b);  return b

number(E):    # entier signé ; E est un tableau de 26 modèles
    k = 0;  while k < 24 and abit(E[k]) = 1:  k = k + 1
    if k > 16:       h = raw(k - 16);  r = (h << 16) | raw(16)
    else if k > 0:   r = raw(k)
    else:            r = 0
    v = 2^k + r - 1
    if v = 0:  return 0
    return -v if abit(E[25]) = 1, else v
```

### Steps

L'unité est coupée en F, F + 160, F + 320… Le premier morceau va de 0 à F − 1 (absent si F = 0) et
le dernier finit à K − 1. Si K ≤ F, il y a un seul morceau. `step` est le nombre de bits de poids
faible à zéro, ou −1 si tout le morceau est nul.

```
Same: 25 modèles;   S: 25 rangées de 32 modèles;   prev = 0

for each morceau:
    if abit(Same[prev]) = 0:
        k = 1;  5 fois:  k = 2k + abit(S[prev][k])
        prev = k - 32;  if prev > 24: invalide
    step = prev - 1
```

### Coefficients

Les blocs de prédiction se coupent tous les B échantillons **à partir de 0**, indépendamment de F ;
le dernier peut être plus court. Ils viennent bloc après bloc à la fin de la première partie, après les lois.
Si au moins un échantillon du bloc est dans un morceau dont le step
n'est pas −1, lire :

```
Keep: 1 modèle;   C: 4 tableaux de 26 modèles;   W: 26 modèles;   Ref: 2 modèles
own = [], cross = {} au début de l'unité;  unité de compte 1/1024

if abit(Keep) = 0:
    p = [0, 4, 8, 12, 16, 20, 24, 32][raw(3)]
    before = références de cross;  vider own et cross
    for i = 0 .. p-1:
        own[i] = number(C[c])        # c = 0 si i < 2;  1 si i < 6;  2 si i < 14;  sinon 3
    if bit 0 de tools à 1:
        for each élément j du même groupe déjà décodé dans cette unité, dans l'ordre de décodage:
            if abit(Ref[1 si j dans before, sinon 0]) = 1:  cross[j] = number(W)
```

Sinon, et quand `Keep` donne 1, les coefficients précédents restent. Une référence de poids 0 fait
quand même partie de `cross`.

### Prédiction

```
mix(t) = clamp((512 + somme sur cross de poids * x_ref[t]) >> 10, -2^25, 2^25)
d(t)   = x[t] - mix(t) pour t >= 0,   0 pour t < 0

step = -1:   x[t] = 0;  chaque filtre apprend (0, 0);  ne rien lire
sinon :
    q1   = clamp(((512 + somme pour i < p de own[i] * d(t-1-i)) >> 10) + mix(t), -2^25, 2^25)
    f[s] = sortie du filtre s, pour chaque s
    P    = clamp(q1 + somme des f[s], -2^23, 2^23 - 1)
    x[t] = sample(v[t], P, step)          # v[t] : valeur lue dans la seconde partie
    r    = x[t] - q1
    for each filtre s, dans l'ordre:  e = r - f[s];  le filtre s apprend (r, e);  r = e
```

**Piège :** `d` utilise les poids du bloc *courant* pour les échantillons passés aussi. Quand `cross`
change, recalculer les 32 dernières valeurs de `d`.

### Filtres adaptatifs

Un filtre de n coefficients et de vitesse mu a des poids w (32 bits signés), des entrées h (h[0] la
plus ancienne) et une énergie E (64 bits). Tout est nul au début de l'unité, et se conserve d'un
bloc de prédiction à l'autre.

```
sortie :  s = somme de w[k] * h[k]                                (64 bits, circulaire)
          clamp((s + 2^23) >> 24, -2^25, 2^25)                    (addition circulaire aussi)

apprendre (v, e):
    v  = clamp(v, -2^25, 2^25)
    T  = E + v*v + 65536;   nb = bitlen(T);   m = T >> (nb - 16)
    g  = (e * mu * 65536) / m                                     (vers zéro)
    sh = nb - 8
    o  = max(0, bitlen(max(|g|, 1)) - 30);   g = g >> o;   sh = sh - o
    if g != 0 and sh > 0:
        for each k:  w[k] += (g * h[k] + 2^(sh-1)) >> sh          (w circulaire sur 32 bits)
    E  = E + v*v - h[0]*h[0]
    retirer h[0], décaler, h[n-1] = v
```

### Lois

Chaque morceau dont le step n'est pas −1 a une loi, qui dit comment ses valeurs sont codées : une échelle
(`scale`), de 0 à 99 (quatre par doublement des valeurs), et une forme (`shape`), de 0 à 2. Elles suivent les
steps dans la première partie.

- `E` : 26 modèles. Les deux probabilités de `E[i]` partent de la valeur i de la table `scale`.
- `H[3][2]` : modèles. Celles de `H[h][i]` partent de la valeur 2h + i de la table `shape`.
- T est la table de `residual` que la loi choisit.

```
law():                                              # scale = 30, shape = 0 avant le premier morceau
    scale = scale + number(E);          if scale < 0 or scale > 99:  invalide
    h = shape;  shape = 0
    while shape < 2 and abit(H[h][shape]) = 1:  shape = shape + 1

T = 3 * (scale if scale < 24, else 24 + ((scale - 10) & 3)) + shape
```

### Valeurs

La seconde partie se lit par les deux bouts, sur tous les morceaux qui ont une loi, dans l'ordre des
échantillons.

- Du début viennent des **mots** de 16 bits, octet de poids faible en premier.
- De la fin viennent des **bits bruts** : le bit de poids faible du dernier octet d'abord, puis en montant dans
  cet octet, puis l'octet d'avant.
- Au-delà de l'autre bout, bits et octets sont nuls. Les deux peuvent se chevaucher dans des données abîmées, ce
  qui n'est pas une erreur en soi. Ignorer les octets qui restent entre eux.

F[T][0..63] sont les fréquences de la table T, et C[T][y] est la somme de celles qui précèdent y.

```
début :     for i = 0, 1:  low = word();  R[i] = (word() << 16) | low
           n = 0                                    # valeurs lues depuis le début de l'unité

plain(c):  les c bits bruts suivants, le premier au poids faible

value(scale, T):
    i = n & 1;  n = n + 1
    slot = R[i] & 4095
    y = le symbole tel que  C[T][y] <= slot < C[T][y] + F[T][y]
    R[i] = F[T][y] * (R[i] >> 12) + slot - C[T][y]
    if R[i] < 2^16:  R[i] = (R[i] << 16) | word()   # une fois au plus, même si R reste en dessous
    if y = 63:                                      # échappement
        c = plain(5);  if c > 26:  invalide
        y = plain(c)
    if scale < 10:                                  # 0, 1, -1, 2, -2...
        return (y + 1) >> 1 if y is odd, else -(y >> 1)
    k = (scale - 10) >> 2
    v = (y << k) | plain(k)                         # jusqu'à 48 bits
    if v != 0 and plain(1) = 1:  v = -v
    return v
```

### D'une valeur à un échantillon

v est la distance à la prédiction, en steps, positive du côté où penche la prédiction.

```
sample(v, P, s):                                    # s = step, 0 à 23
    half = 2^(s-1) if s > 0, else 0
    pq = (P + half) >> s
    if P < (pq << s):  v = -v
    x = (pq + v) << s
    if x < -2^23 or x > 2^23 - 1:  invalide
    return x
```

Un v de taille 2^26 ou plus est invalide. Le vérifier avant d'appeler `sample`, dont le décalage pourrait
déborder.

### Tables

[tables/v1.txt](tables/v1.txt) fait foi, et un décodeur en a besoin : `residual` a été apprise sur du son réel
et ne suit aucune formule. Il y a une table par ligne : son nom, puis ses valeurs.

| Table | Valeurs | crc32, valeurs en entiers de 32 bits petit-boutistes |
|---|---|---|
| `residual` | 84 tables de 64 fréquences, l'une après l'autre ; la somme de chacune est 4096 | 0xAB0D48A3 |
| `scale` | 9775, 15941, 14835, 24562, 351, 1598, 32768 (19 fois), 35851 | 0x592D7DDC |
| `shape` | 7572, 9921, 57167, 844, 51235, 57722 | 0x5EE762EC |

## 2.6 DIGEST

`method` (`uv`) puis, pour la méthode 0, un `u32` par élément, dans l'ordre des indices : le crc32 de
ses échantillons dans cette unité, chacun en entier signé de 32 bits petit-boutiste. Les échantillons
1, −1, 8388607 donnent 0xB297FDB3. Ignorer un bloc d'une autre méthode.

Un décodeur qui vérifie, ou qui continue après un dommage, compare les éléments qu'il décode ; tout
autre peut le faire. Si le `check` de l'UNIT est juste et qu'une valeur diffère, l'encodeur ou le
décodeur est en faute : traiter l'unité comme invalide, avec une erreur particulière qui nomme
l'unité et l'élément.

## 2.7 PROGRAMME

Inutile pour décoder les échantillons. Un fichier qui a un bloc MOTION, SOURCE ou GAINS doit en avoir un.
Les types des blocs suffisent pour le voir : un lecteur de fichiers entiers refuse donc un fichier qui n'en a
pas, même s'il ne décode que les échantillons. Un décodeur qui reçoit les unités seules, d'un conteneur,
ne peut pas le savoir et les décode.

| Champ | Type | |
|---|---|---|
| tool | str | programme qui a écrit le flux |
| start | sv | échantillon de l'horloge de l'image où joue l'échantillon 0 |
| fps_num, fps_den | uv, uv | cadence de l'image ; 0 et 0 si inconnue, un seul 0 est invalide |
| grids | nombre en uv, puis chacune | |
| elements | M fois, sans nombre | dans l'ordre des indices |
| groups | nombre en uv, puis chacun | |
| presentations | nombre en uv, puis chacune | la première est celle par défaut. Sans aucune, jouer tous les éléments |
| sources | nombre en uv, puis chacune | |

**Chaque** grille, élément, groupe, présentation et source est précédé de sa longueur en octets
(`uv`). Un indice qui ne désigne aucun élément ou aucune grille est invalide.

**Grille** : ce que valent les codes des métadonnées. Une valeur est exactement `code / dénominateur`.

| Champ | Type | |
|---|---|---|
| system | uv | 0 : pièce, cartésien ; 1 : autour de l'auditeur, polaire ; autres invalides |
| d_pos | uv × 3 | dénominateurs des coordonnées |
| d_size, d_gain, d_scalar | uv × 3 | de la taille, du gain en dB, et de importance, screen, depth, decorrelation et divergence |

- Cartésien : x de −1 à gauche à 1 à droite, y de −1 derrière à 1 devant, z −1 au sol, 0 aux
  oreilles, 1 au plafond.
- Polaire : azimut en tours (0 devant, positif à droite), élévation en tours (positive vers le
  haut), distance (1.0 est la référence).
- Les dénominateurs vont de 1 à 2^24. La valeur absolue d'une coordonnée ou d'une taille est
  inférieure à 2, celle d'un gain en dB inférieure à 128 ; le reste est invalide. Les valeurs qui
  utilisent `d_scalar` ne sont pas bornées.

**Élément**

| Champ | Type | |
|---|---|---|
| kind | uv | 0 canal fixe, 1 objet, 2 composante ambisonique ; autres invalides |
| grid | uv | indice d'une grille |
| name | str | peut être vide |
| *kind 0 :* label | uv | |
| *kind 0 :* has_pose, [azimuth, elevation] | uv, [sv, sv] | 0 ou 1 ; angles seulement si 1, en 1/100 de degré, sens d'une grille polaire |
| *kind 2 :* order, component, norm | uv × 3 | numéro ACN, de order² à order² + 2·order ; 0 SN3D, 1 N3D, autres invalides |

Labels : 0 L, 1 R, 2 C, 3 LFE, 4 Ls, 5 Rs, 6 Tfl, 7 Tfr, 8 Tsl, 9 Tsr, 10 Tbl, 11 Tbr,
12 Lsc, 13 Rsc (tous deux devant, entre C et L ou R), 14 Lb, 15 Rb, 16 Cb, 17 Tc, 18 Lsd,
19 Rsd, 20 Lw, 21 Rw, 22 Tfc, 23 LFE2, 25 Lh, 26 Rh, 27 Ch, 28 Lhs, 29 Rhs, 255 inconnu.
Lire tout autre label, 24 compris, comme 255.

**Groupe** : role (`uv` : 0 non indiqué, 1 dialogue, 2 musique et effets, 3 audiodescription,
4 commentaire ; les autres se lisent 0), langue (`str`), nom (`str`), gains minimal et maximal que
l'auditeur peut appliquer (`sv`, `sv`, 1/4 dB, un minimum au-dessus du maximum est invalide), nombre
d'éléments (`uv`), indices (`uv` chacun).

**Présentation** : nom (`str`), langue (`str`), nombre d'éléments (`uv`), indices de tous les éléments
qu'elle joue (`uv` chacun), nombre de mesures (`uv`), chacune en genre (`uv`) et valeur (`sv`, 1/100),
puis `level` (`uv`, 0 à 3, 0 s'il est absent, voir 2.11). Genres : 0 sonie intégrée (LKFS), 1 sonie sur
le dialogue (LKFS), 2 plage de sonie (LU), 3 crête vraie (dBTP), 5 niveau du
dialogue annoncé par la source (LKFS) : recopié et non mesuré, donc le genre 1 passe avant si les deux
sont là. De plusieurs genres 5, le premier compte. Ignorer les autres, 4 compris.
Ensuite, s'il reste quelque chose, le nombre de ses suites de gains (`uv`) et, pour chacune, sa
longueur (`uv`), son numéro (`uv`), sa force (`uv`), sa portée (`uv`) et son étiquette (`str`) : voir
les sections 6.3 et 9a de BITSTREAM.md.

Un élément cité deux fois dans un groupe ou une présentation est invalide. Les langues sont des
étiquettes BCP 47, ou vides ; un décodeur n'en refuse jamais une mal formée.

**Source** : format (`str`), flags (`uv` : bit 0, son audio était avec perte ; bit 1, ses échantillons
ont été arrondis avant codage ; ignorer les autres), nombre de canaux (`uv`), puis pour chaque canal
l'élément qui le contient (`uv`). Le même élément peut revenir plusieurs fois.

## 2.8 MOTION

Un nombre (`uv`) d'enregistrements, au plus un par élément :

| Champ | Type | |
|---|---|---|
| element | uv | inférieur à M |
| length | uv | octets du reste de l'enregistrement ; ignorer ceux qui restent à la fin |
| state | nombre d'octets en uv, puis son contenu | valeurs juste avant le premier échantillon de l'unité |
| events | nombre en uv, puis chacun | dans l'ordre du temps |

Un élément sans enregistrement, ou dans une unité sans MOTION, a les valeurs par défaut pendant
toute l'unité.

**Événement** : longueur en octets (`uv`), délai en échantillons depuis l'événement précédent de
l'élément ou, pour le premier, depuis le début de l'unité (`uv`), `ramp` en échantillons (`uv`, au plus
2^28), `mask` (`uv`), puis la valeur de chaque propriété de `mask`, bit le plus faible en premier. Les
événements tombent sur des échantillons inférieurs à K. Plusieurs peuvent tomber sur le même et
s'appliquent dans l'ordre. Sauter grâce à la longueur les valeurs des bits inconnus, qui viennent en
dernier.

| Bit | Propriété | Valeur | Rampe | Défaut |
|---|---|---|---|---|
| 0 | position | sv × 3 | oui | 0, 0, 0 ; en polaire, distance 1.0 |
| 1 | gain | uv : 0 est le silence, sinon 1 + le code en dB transformé comme pour `sv` | oui | 0 dB |
| 2 | size | uv × 3 | oui | 0, 0, 0 |
| 3 | active | uv, 0 ou 1 | non | 1 |
| 4 | importance | uv | non | d_scalar (1.0) |
| 5 | snap | uv, 0 ou 1 | non | 0 |
| 6 | zones | uv, code de la source | non | 0 |
| 7, 8, 9, 10 | screen, depth, decorrelation, divergence | uv chacun | non | 0 |
| 11 | content | uv : bit 0 dialogue, bit 1 musique | non | 0 |
| 12 | no_trim | uv, 0 ou 1 | non | 0 |

Un drapeau (bits 3, 5, 12) autre que 0 ou 1 est invalide. Une propriété présente dans l'événement
commence une nouvelle rampe, de la valeur *qu'elle a atteinte* à la valeur donnée ; `ramp` = 0 est un
saut. Une propriété absente n'est pas touchée, et une rampe en cours continue. Les propriétés sans
rampe changent aussitôt.

**État** (`state`) : `mask` (`uv`), `ramping` (`uv` : chacun de ses bits est aussi dans `mask`, et les bits 3
à 12 sont à 0), puis pour chaque bit de `mask`, le plus faible en premier :

1. la valeur cible, comme dans un événement ;
2. si elle est en rampe : échantillons écoulés (`uv`), échantillons au total (`uv`, 1 à 2^28, supérieur
   aux écoulés), et la valeur de départ en virgule fixe : `sv` × 3 pour position et size, niveau (`sv`)
   et fondu (`uv`, au plus 2^30) pour gain. À l'échantillon t de l'unité, tau vaut écoulés + t.

Les propriétés absentes de `mask` ont leur valeur par défaut. Toujours prendre l'état écrit, même s'il
diffère de la fin de l'unité précédente : il a pu y avoir un raccord. Ce n'est pas un événement.
Sauter grâce au nombre d'octets les valeurs des bits inconnus, qui viennent en dernier.

**Virgule fixe** : 2^30 vaut 1.0 pour les coordonnées, tailles et fondus, un tour pour un azimut, et
256 dB pour un niveau de gain. Un code c de dénominateur D devient `floor((c * 2^31 + D) / (2D))` ;
pour un gain, remplacer D par 256 D. Une valeur en virgule fixe écrite dans le flux doit être
inférieure à 2^31 en valeur absolue.

**Valeur d'une rampe** de L échantillons, tau échantillons après son début :

```
value(tau) = from + floor(((to - from) * tau * 2 + L) / (2L))     0 <= tau < L
value(tau) = to                                                   tau >= L
```

À l'échantillon d'un événement, tau vaut 0. Une rampe y est encore à sa valeur de départ. Après un saut,
ou pour une propriété sans rampe, cet échantillon a déjà la nouvelle valeur.

- L'**azimut** n'est pas réduit pendant une rampe : une cible peut donc être un tour plus loin. Quand la
  rampe finit ou qu'une nouvelle commence, le ramener entre −1/2 (inclus) et 1/2 (exclu).
- Le **gain** est une paire, niveau et fondu. Amplitude = `10^(level * 256 / 2^30 / 20) * fade / 2^30`, en
  nombres réels. Le niveau et le fondu varient ensemble :
  - vers une valeur en dB, le niveau va vers elle et le fondu vers 2^30. Si le fondu est à 0 au départ,
    le niveau prend sa cible aussitôt. Appliquer aussi cette règle à un état lu en rampe ;
  - vers le silence, le niveau ne bouge pas pendant la rampe et le fondu va à 0 ;
  - au repos dans le silence, une fois la rampe finie ou après un saut, le niveau vaut 0.

Un lecteur peut évaluer les rampes une fois par bloc audio, en virgule flottante. Les tests de
conformité comparent la loi exacte.

## 2.9 CURVES

Facultatif : un lecteur qui saute ce bloc suit les rampes de MOTION. Un nombre (`uv`) de courbes, dans
l'ordre des éléments, puis des propriétés, puis de `begin`, chacune précédée de sa longueur (`uv`) :

| Champ | Type | |
|---|---|---|
| element, property | uv, uv | 0 position, 1 gain, 2 size |
| begin | sv | depuis le début de l'unité ; négatif si elle a commencé avant |
| duration | uv | L, 1 à 2^28 |
| deviation | uv | plus grand écart avec les rampes de base, en 1/1024 de 1.0, d'un tour ou de 256 dB ; pour information |
| path | uv | 1 ligne droite, 2 Bézier cubique |
| P0, P3, puis P1, P2 si path = 2 | sv | dans cet ordre ; virgule fixe ; 3 valeurs chacun, 1 pour le gain |
| progress | uv | |
| x1, y1, x2, y2 | u16 × 4 | seulement si progress = 15 |

| Progress | x1, y1, x2, y2 (1/65535) |
|---|---|
| 0 linéaire | aucun, s = w |
| 1 départ lent | 27525, 0, 65535, 65535 |
| 2 arrivée lente | 0, 0, 38010, 65535 |
| 3 départ et arrivée lents | 27525, 0, 38010, 65535 |
| 15 libre | dans le flux |

De `begin` à `begin + L − 1`, la courbe remplace la valeur de base, qui continue en dessous : un
événement part toujours de la valeur *de base*. Une courbe de gain n'agit que sur le niveau. Une courbe
touche son unité (`begin` < K et `begin + L` > 0) et est réécrite dans chaque unité qu'elle touche. Des
courbes en désordre, hors de l'unité, ou qui se chevauchent pour une même propriété d'un élément sont
invalides. Ignorer une courbe dont la propriété, le path ou le progress est inconnu, mais vérifier quand même son ordre, sa place et
  l'absence de chevauchement. Ignorer les octets qui restent à la fin d'une courbe.

```
mixto(a, b, u) = a + (((b - a) * u + 2^29) >> 30)
bez(a, b, c, d, u):  e = mixto(a,b,u);  f = mixto(b,c,u);  g = mixto(c,d,u)
                     h = mixto(e,f,u);  i = mixto(f,g,u);  return mixto(h,i,u)
fix(k) = (k * 2^31 + 65535) / 131070

en tau = 0 la valeur est P0;  pour 0 < tau < L:
    w = floor(tau * 2^30 / L)
    lo = 0;  for n = 29 down to 0:
                 if bez(0, fix(x1), fix(x2), 2^30, lo + 2^n) <= w:  lo = lo + 2^n
    s = bez(0, fix(y1), fix(y2), 2^30, lo)            (progress 0:  s = w)
    path 1:  mixto(P0, P3, s)          path 2:  bez(P0, P1, P2, P3, s)
```

Calculer chaque coordonnée séparément, puis ramener un azimut entre −1/2 et 1/2.

## 2.10 SOURCE

Indice de la source (`uv`, dans la liste de PROGRAMME), étiquette (`str`, nomme le format d'origine et la
structure), délai en échantillons depuis le début de l'unité (`uv`, inférieur à K ; 0 hors des unités),
puis des octets opaques jusqu'au bout. Un lecteur l'ignore. Les outils gardent l'ordre des blocs d'une
même source.

## 2.11 Niveaux

Un niveau borne ce qu'un flux demande au décodeur, qui sait ainsi avant de commencer s'il peut jouer
jusqu'au bout.

**Les chiffres sont provisoires.** Ils n'ont jamais été mesurés sur un petit appareil, comme un lecteur
embarqué. Si des mesures en demandent d'autres, ils viendront soit d'un niveau 4, qui laisse tels quels les
fichiers des niveaux 1 à 3 et qu'un décodeur qui ne le connaît pas refuse, soit, si un chiffre de ces trois
niveaux change, d'une version 2, que les décodeurs de la version 1 refusent.

| Plus grande valeur permise | 1 compact | 2 salon | 3 production |
|---|---|---|---|
| éléments M | 16 | 32 | 128 |
| sample_rate, Hz | 48000 | 96000 | 192000 |
| U | 1 s | 1 s | 1 s |
| M × U, échantillons | 768000 | 3072000 | 12288000 |
| éléments d'un groupe de codage, si le bit 0 de `tools` est à 1 | 8 | 8 | 16 |
| références d'un élément dans un bloc de prédiction | 4 | 4 | 8 |
| coefficients de tous les filtres ensemble | 1024 | 1024 | 1024 |
| unités qui commencent en une seconde | 20 | 20 | 50 |
| octets d'un bloc UNIT (et `largest_unit`) | 3072000 | 12288000 | 49152000 |
| événements d'un élément en une seconde | 250 | 250 | 1000 |
| courbes d'une propriété d'un élément qui commencent en une seconde | 50 | 50 | 200 |
| octets de PROGRAMME et des blocs SOURCE avant la première UNIT | 65536 | 65536 | 1048576 |

- Les tailles en octets sont celles de blocs entiers, du type au contrôle.
- « Une seconde » est toute suite de `sample_rate` échantillons, ou le flux entier s'il est plus court. Une courbe compte une fois, là où elle
  commence ; si elle a commencé avant la première unité qui la contient, elle compte au premier
  échantillon de celle-ci. Une unité peut donc contenir une courbe de plus que la borne : une courbe
  qu'une unité précédente a déjà comptée. Un décodeur peut contrôler chaque unité seule.
- Un flux qui dépasse le niveau qu'il annonce est invalide.
- Un décodeur indique le plus haut niveau qu'il accepte, et refuse les niveaux supérieurs avant de
  décoder.
- Il refuse un flux sans niveau, sauf s'il se fie au niveau d'une présentation qu'il accepte (ci-dessous),
  s'il l'a lu en entier et trouvé dans ses limites, ou si l'utilisateur a demandé d'essayer.
- **Niveau d'une présentation** : il annonce ce que demande cette présentation jouée seule. Éléments,
  M × U, taille des groupes, références, événements et courbes se comptent alors sur les éléments dont
  elle a besoin : ceux qu'elle joue et, si le bit 0 de `tools` est à 1, leurs groupes de codage entiers.
  Les autres bornes restent celles du flux entier. Un décodeur qui n'accepte pas le niveau de HEAD, ou
  n'en trouve pas, peut se fier à celui-ci s'il l'accepte, et ne décode alors rien d'autre. Il ne contrôle que le niveau auquel il se fie.
  S'il change de présentation, au début d'une unité, il recompte à partir de là les unités par seconde.

## 2.12 Dommages

Par défaut, un décodeur donne les unités qui précèdent le premier défaut, puis s'arrête. **Pour une
première implémentation, s'en tenir là.** La suite concerne un lecteur à qui l'on demande de continuer.

**Dommage ou défaut ?** Un dommage est un contrôle faux, des octets qui ne se lisent pas comme un bloc,
ou des données absentes. Un contenu invalide sous des contrôles justes est un défaut, et arrête toujours
le lecteur. Si le `check` d'une UNIT est juste, tout problème à l'intérieur est un défaut. S'il est faux,
rien de ce qu'elle contient n'arrête le lecteur.

**Le temps ne bouge jamais.** Le son perdu devient un silence de même durée, jusqu'au `start` de la
prochaine bonne unité, ou jusqu'à N à la fin. Si N n'est pas indiqué, le son finit à la dernière durée
connue et le lecteur dit qu'il en manque peut-être.

**Ordre de travail** : trouver l'unité suivante ; si son `check` est faux, lire ses blocs un par un ; relever ce
qui manque ; appliquer le tableau des effets.

### Quelle unité vient ensuite

Une UNIT est *connue par ses premiers champs* si `fields_check` est juste, si les champs sont possibles
(K de 1 à U, `start + count` ≤ 2^40, F ≤ 159), si elle ne commence pas avant la fin de la dernière unité
utilisée, si son `index` est possible, et si elle ne dépasse pas N.

- **Index possible** : s'il manque g échantillons depuis la fin de la dernière unité utilisée, bonne ou abîmée, le nombre n d'unités
  absentes vérifie ceil(g / U) ≤ n ≤ g. Si un niveau est annoncé, ces n unités doivent aussi tenir dans sa
  borne d'unités par seconde (celle de la présentation, pour un lecteur qui se fie à son niveau), avec celles qui ont été trouvées. Une bonne unité d'un autre `index` est un
  défaut. Les échantillons qui manquent avant un N indiqué suivent la même règle.
- **Longueur d'un bloc abîmé du fichier** : ne la croire que si le fichier finit juste après, ou si l'un de
  ceux-ci y commence : une UNIT au `check` juste, une UNIT connue par ses premiers champs, un HEAD ou un
  PROGRAMME au contrôle juste. Ne pas la croire si une UNIT connue par ses premiers champs *et* au `check`
  juste commence dans ce qui a été lu comme le type, la longueur et, si le bloc abîmé est connu par eux,
  les premiers champs (après leur premier octet).
- **Sinon, chercher** le prochain endroit où une UNIT est connue par ses premiers champs et a un `check`
  juste. L'unité abîmée va alors jusque-là, ou jusqu'à la fin du fichier, moins 4 octets. Les autres
  unités abîmées entre les deux sont perdues, et leurs octets comptent comme un bloc abîmé à sa fin.
- Avant la première UNIT, tant qu'aucun PROGRAMME n'a été lu, un PROGRAMME au contrôle juste compte
  comme une telle UNIT dans les deux cas.
- Ne pas utiliser une unité abîmée si la suivante commence avant sa fin.

Dans un conteneur, chaque paquet est une unité, et il n'y a rien à chercher.

### Dans une unité abîmée

Si `fields_check` est faux, toute l'unité est perdue. Sinon, lire ses blocs l'un après l'autre :

- Un bloc au contrôle faux ne donne rien, pas même son type. Ne croire sa longueur que si un bon bloc
  commence juste après, ou si l'unité finit là. Mais si un bon bloc commence dans les octets lus comme le
  type et la longueur, après le premier, reprendre à ce bloc. À défaut des deux, le reste est perdu.
- **Toute l'unité** est perdue si aucun contrôle interne ne montre où est le dommage : les bons blocs se
  suivent du premier jusqu'au `check` de l'UNIT. C'est le cas si, 4 octets après le dernier d'entre eux,
  l'UNIT finit selon sa longueur, le fichier ou le paquet finit, ou commence quelque chose qui n'est juste
  que hors d'une unité : une UNIT au `check` juste, ou au `fields_check` juste avec des champs possibles
  (sans regarder sa place), ou un autre bloc dont le contrôle est juste à partir de 0xFFFF.
- Elle l'est aussi si les bons blocs brisent l'ordre d'une façon que les blocs abîmés n'expliquent pas : un
  élément répété ou ≥ M ; un second MOTION, CURVES, DIGEST ou GAINS ; MOTION après CURVES ; un type de 1 à 3 ou
  impair inconnu ; AUDIO après MOTION, CURVES, SOURCE, DIGEST ou GAINS ; ou l'un de ces cinq précédé de moins de
  blocs abîmés qu'il ne manque de blocs devant lui (tous les AUDIO et, avant CURVES, le MOTION).
- Un bloc au contrôle juste mais au contenu invalide, ou au-delà du niveau, est perdu à un endroit connu.
  Pour AUDIO, l'élément est muet et, si le bit 0 de `tools` est à 1, ceux de son groupe qui viennent après
  le sont aussi. Un DIGEST au contrôle juste qui contredit un élément a le même effet.
- **Tout le reste, s'il n'a pas de bon bloc, est perdu à un endroit inconnu**, même si un bloc abîmé semble être
  le bon : des blocs entiers peuvent manquer sans laisser de trace. En particulier, dans un flux avec
  PROGRAMME, une unité abîmée sans bon MOTION a toujours perdu son mouvement.

| Perdu | Effet dans cette unité |
|---|---|
| AUDIO : pas de bon bloc pour un élément | l'élément est muet et, si le bit 0 de `tools` est à 1, tout son groupe de codage aussi |
| MOTION : pas de bon bloc, dans un flux avec PROGRAMME | continuer depuis la fin de l'unité précédente comme sans événement, sans les courbes |
| MOTION, si celui de l'unité précédente était perdu aussi, ou s'il n'y en a pas (après un saut) | tous les éléments sont muets jusqu'à ce qu'une unité donne un état |
| CURVES | suivre les rampes de base |
| SOURCE, DIGEST | aucun |
| GAINS | pour qui les a demandés, la rampe en cours continue, puis le gain reste |
| premiers champs, ou unité entière | tous les éléments sont muets, et leur mouvement est perdu |
| HEAD | rien ne peut être décodé |
| PROGRAMME | rien ne joue, sur tout le flux, même si les échantillons peuvent encore être décodés |

Si aucun PROGRAMME n'a été trouvé, tout dommage avant la première UNIT a pu en être un. L'exception est
d'au plus 8 octets valant 0x80 ou plus juste avant cette UNIT, tant qu'aucune unité n'a besoin d'un
PROGRAMME.

La bonne unité suivante rétablit tout, exactement. Le décodeur signale quels éléments et quels
échantillons sont perdus ; il ne devine rien et ne fait pas de fondu.

## 2.13 Coupes et raccords

Les flux se coupent et se raccordent entre les unités, et une unité peut avoir n'importe quelle durée :
une coupe peut donc tomber sur n'importe quel échantillon, en recodant une seule unité.

- **Les deux côtés doivent partager** la fréquence, U, B, `tools`, les éléments, les groupes de codage et les
  filtres ; et dans PROGRAMME les grilles, éléments, groupes, présentations (hors mesures, niveau
  annoncé par la source, suites de gains et niveaux), la cadence et, si des blocs SOURCE y renvoient, les listes de sources.
- **Réécrire** `index` et `start` des unités déplacées, `total` et `largest_unit`. Si les H des deux côtés
  ne sont pas identiques octet pour octet, garder un HEAD et réécrire les contrôles des unités venues avec l'autre.
- **Réécrire les contrôles d'une unité** se fait dans cet ordre : `fields_check`, le contrôle de chaque bloc
  interne (ils en partent), puis `check`. Le son n'est pas recodé.
- **PROGRAMME** : retirer ou refaire les mesures. Le niveau annoncé par la source (genre 5) n'en est pas
  une : une coupe le garde, un raccord ne le garde que si les deux côtés annoncent le même.
  Un raccord ne garde les suites de gains que si chaque présentation a les mêmes des deux côtés ; sinon il
  les retire toutes, et leurs GAINS.
  Retirer les n premiers échantillons ajoute n à `start`.
- **Niveaux** : annoncer le plus haut des deux, ou aucun si un côté n'en annonce pas et n'a pas été lu en entier
  et trouvé dans un niveau. Recompter unités,
  événements et courbes sur les secondes autour du raccord, et aussi après une simple coupe : une courbe en cours
  au nouveau début commence à y compter. Faire de même pour chaque présentation.
  S'il y a trop d'unités, des voisines courtes peuvent être recodées en une seule, mais seulement si une
  seule unité peut porter exactement les mêmes métadonnées. Sinon, ou si des événements ou des courbes
  dépassent la borne, annoncer un niveau plus haut ou aucun, ou refuser le raccord. Un autre
  niveau dans HEAD change H : toute unité faite avec un autre H reçoit de nouveaux contrôles, des deux
  côtés s'il le faut. Le niveau d'une présentation n'est pas dans H.
- **SOURCE au niveau du fichier** du second côté : dans la première unité après le raccord, après ses blocs
  AUDIO et avant ses autres blocs SOURCE, avec un délai de 0.
- **Les courbes coupées par le raccord** gardent leurs champs. Elles ne rejoignent plus les rampes de base du
  côté qui a été coupé.

[BITSTREAM.md, section 12](BITSTREAM.md#12-cuts-and-joins) donne les cas particuliers.

## 2.14 Transport

**Matroska** ([MATROSKA.md](MATROSKA.md)) : les octets qui précèdent la première UNIT forment le
`CodecPrivate`, et chaque UNIT est un Block, avec les blocs à sauter qui la suivent. Remis bout à bout, ils
redonnent le fichier `.opy` à l'octet près.

| Élément | Valeur |
|---|---|
| `CodecID` | `A_OPY1` (provisoire) |
| `TrackType`, `Channels` | 2 ; et toujours 2, que les lecteurs ignorent |
| `SamplingFrequency`, `BitDepth` | ceux de HEAD |
| `DefaultDuration` | U × 10^9 / sample_rate, à la nanoseconde la plus proche |
| Block | image clé, sans *lacing* ni `ContentEncodings`. `SimpleBlock` si K = U, sinon `BlockGroup` avec `BlockDuration` |
| Horodatage | (`start` de PROGRAMME + `start` de l'UNIT) / sample_rate, arrondi au tick le plus proche, 1 ms au plus |

- Une piste peut être coupée partout entre deux Blocks, ou raccorder des parties de même `CodecPrivate` :
  accepter n'importe quelle première unité, un saut d'`index` et une fin prématurée.
- Jouer les unités consécutives bout à bout en comptant les échantillons. Ne revenir à l'horodatage qu'après
  un trou ou un recouvrement de plus de 2 ms, ou une dérive de plus de 20 ms.
- Avec un `start` négatif, retarder les autres pistes : Matroska n'a pas de temps négatif.

**IEC 61937** ([IEC61937.md](IEC61937.md)) : une encapsulation privée, pour un lien synchrone entre deux
machines qui la connaissent toutes deux. Elle a été essayée en mémoire et sur des fichiers, **jamais sur une
vraie liaison**. Tout autre appareil la joue comme un bruit fort. Le transport MP4
n'est pas encore écrit.

---

# Partie 3. Écrire un encodeur

Le codeur est symétrique : dérouler le décodeur de 2.5 avec les échantillons connus, en remplaçant chaque
lecture par l'écriture correspondante. Tous les états évoluent alors de la même façon.

## 3.1 Codeur arithmétique

```
début :    low = 0 (64 bits);  range = 0xFFFFFFFF;  held = 0;  n = 1;  out = []

shift:     if low < 0xFF000000 or low >= 2^32:
               c = low >> 32
               ajouter (held + c) & 255 à out;  n - 1 fois:  ajouter (255 + c) & 255
               held = (low >> 24) & 255;  n = 0
           n = n + 1;  low = (low & 0x00FFFFFF) << 8

renorm:    while range < 2^24:  range = range << 8;  shift

put_bit(P, b):    m = (range >> 16) * P
                  if b = 1:  range = m      else:  low += m;  range -= m
                  renorm
put_raw(n, v):    range = range >> n;  low += v * range;  renorm

fin :      5 fois shift;  retirer le premier octet de out;  retirer les octets nuls de la fin
```

## 3.2 Inverse des lectures

- **number(v)** : m = |v| + 1, k = bitlen(m) − 1. Écrire k uns avec E[0] … E[k−1], puis un zéro avec E[k] si
  k < 24. Écrire m − 2^k en k bits bruts (au-delà de 16 bits : k − 16 bits, puis 16). Si v ≠ 0, écrire le signe
  avec E[25]. |v| vaut au plus 2^25 − 2.
- **valeur d'un échantillon** : v = (x >> s) − pq, avec pq comme dans `sample`, de signe inversé si P < (pq << s).
- **symbole d'une valeur** : pour scale < 10, y = 2|v| − 1 si v > 0, sinon 2|v|. Autrement y = |v| >> k, puis les k
  bits de poids faible de |v| en bits bruts, puis un bit de signe (1 si v < 0) si v ≠ 0. Si y ≥ 63 ou F[T][y] = 0, le
  symbole est 63, et ces bits bruts viennent d'abord : c = bitlen(y) sur 5 bits, puis y sur c bits.
- **step** d'un morceau : nombre de bits nuls au bas du OU de ses échantillons, ou −1.

## 3.3 Écrire la seconde partie

Écrire les bits bruts dans l'ordre où ils sont lus, bit de poids faible de chaque octet en premier, puis inverser
l'ordre de ces octets. Les symboles se codent **du dernier au premier** :

```
début :   R = [2^16, 2^16];  words = []
pour chaque valeur, de la dernière à la première (i = son numéro, depuis 0; y, T = son symbole et sa table):
    r = R[i & 1];  f = F[T][y];  c = C[T][y]
    if r >= f * 2^20:  ajouter r & 65535 à words;  r = r >> 16
    R[i & 1] = ((r / f) << 12) + (r mod f) + c
fin :     R[0], R[1] (u32 chacun), les mots en ordre inverse (u16 chacun), puis les octets de bits bruts inversés
```

Les données codées du bloc AUDIO sont alors la longueur de la première partie (`uv`), la première partie et
celle-ci. Pour un élément muet, n'écrire que les steps, ou rien du tout. Aucun octet ne peut être ajouté après la
seconde partie, qui se lit depuis sa fin.

## 3.4 Ce qu'un encodeur doit respecter

- Des unités de U échantillons, sauf la dernière et autour d'un raccord. Un U usuel est une demi-seconde, ou une
  seconde si la fréquence est impaire.
- Si le bit 0 de `tools` est à 1, tous les éléments d'un groupe de codage appartiennent aux mêmes
  présentations : couper une langue n'oblige alors jamais à la décoder.
- L'état de MOTION est exactement la fin de l'unité précédente, à l'échantillon près. Un élément qui n'est pas
  à ses valeurs par défaut a un enregistrement dans chaque unité.
- Une cible répétée pendant une rampe la relance : écrire l'événement.
- Là où une courbe commence et finit, la base a la même valeur (azimut à un tour près) et une rampe commence
  ou finit. Une courbe de gain demande un fondu à 2^30. Ne jamais ajuster une courbe sur les rampes d'une
  source.
- `total` est indiqué s'il est connu. Pour remplir `total` et `largest_unit` à la fin, réserver leurs octets
  avec des groupes de tête nuls, puis réécrire le contrôle de HEAD.
- DIGEST devrait être écrit, à partir des échantillons donnés au codeur et non d'un décodeur.
- Le niveau annoncé est le plus bas que le flux respecte. Il fait partie de H : il se choisit donc en premier.
- Les mesures ne s'écrivent que pour les présentations de canaux fixes (ITU-R BS.1770-5, EBU Tech 3342 ;
  détails dans BITSTREAM.md, 6.3).

## 3.5 Des choix qui marchent

Rien ici n'est normatif : tout choix donne un flux valide. L'[encodeur](encoder/) du projet fait ainsi.

| Choix | Méthode |
|---|---|
| step_phase | essayer F = 0, 8, … 152 ; garder celui où les deux moitiés de chaque morceau de 160 échantillons ont les nombres de bits nuls les plus proches |
| own | pour chaque ordre p, moindres carrés pondérés (Cholesky, légèrement régularisé), arrondis à 1/1024 ; poids = inverse de l'énergie locale de l'erreur, sur environ 64 échantillons, le même par tranche de 32 |
| coût d'un candidat | ½ · n · log2(énergie d'erreur / n) + Σ (2 · log2(\|c\| + 1) + 1,2) bits. Garder les coefficients précédents ne coûte rien |
| cross | partir de toutes les références, après prédiction propre de tous les signaux ; retirer la moins utile, une à une ; garder l'ensemble le moins cher. Alterner avec `own`, 3 tours |
| loi | essayer les échelles à 2 près autour de celle que suggère la moyenne de \|v\|, avec les trois formes ; garder la plus courte |
| ordre de décodage | recherche dans les groupes de 8 éléments au plus, sinon du plus fort au plus faible |
| groupes | 8 éléments au plus, 4 références par bloc au plus |
| filtres | aucun (simple), 32 et 16 coefficients (moyen), ou 256, 32 et 16 (complet), vitesse 330 |

Un encodeur minimal peut écrire `tools` = 0, aucun filtre, p = 0, F = 0 et une seule loi pour tous les morceaux,
par exemple échelle 98 et forme 0. Ses fichiers sont valides,
seulement plus gros.

---

# Partie 4. Tester

## 4.1 Un fichier entier, octet par octet

[header-lowest.opy](vectors/v1/accepted/header-lowest.opy) fait 62 octets : un élément, un échantillon, 8 kHz,
aucun niveau. L'échantillon vaut **−3532**.

```
4f505931                "OPY1"
01 14                   HEAD, 20 octets
   01 00                version 1, tools 0
   c03e 18              8000 Hz, 24 bits
   01 40 a001           U = 1, B = 64, step_size = 160
   01 808080808000      total = 1; largest_unit = 0, avec de la place réservée
   01 00 00 00          M = 1, groupe 0, aucun filtre, niveau 0
   24 ae                contrôle 0xAE24
03 1c                   UNIT, 28 octets
   00 00 01 00          index 0, start 0, count 1, step_phase 0
   97 0a                fields_check 0x0A97
   05 12                AUDIO, 18 octets
      00                élément 0
      06                longueur de la première partie
      f007a54e9757      step 2;  scale 44, shape 0;  Keep = 1, donc aucun coefficient
      f0ec 0700         R[0] = 0x0007ECF0
      0000 0100         R[1] = 0x00010000
      01 73             bits bruts, lus depuis le 73
      d5 f0             contrôle 0xF0D5, à partir de 0x0A97
   c9 0d d8 3c          contrôle 0x3CD80DC9, crc32 de H et du bloc

H = 01 00 c03e 18 01 40 a001 01 00 00 00          crc16(H) = 0xE98C

T = 78;  slot = 0xCF0 = 3312, y = 3;  k = 8, plain(8) = 0x73, plain(1) = 1
v = -((3 << 8) | 0x73) = -883;  P = 0;  x = -883 << 2 = -3532
```

## 4.2 Ordre de travail

1. Entiers, contrôles, blocs, HEAD et UNIT : le fichier ci-dessus.
2. Décodeur binaire, modèles, steps, lois, valeurs : `accepted/silence`, puis `plain.opy`.
3. Filtres : `filters.opy`. Prédiction entre éléments : `cross.opy`, puis `cross-filters.opy`.
4. PROGRAMME et MOTION : les lignes `base` de `accepted/`. Puis CURVES : les lignes `curves`.
5. Tout `refused/`, puis `damaged/` si le lecteur continue après un dommage.

Les quatre fichiers à la racine de [vectors/v1/](vectors/v1/README.md) donnent les mêmes échantillons. Leur
empreinte FNV-1a 64, sur des échantillons signés de 32 bits petit-boutistes, élément après élément, est
`3b594d833d77289a`.

## 4.3 Erreurs fréquentes

- Les modèles des lois partent des valeurs de `scale` et `shape`, tous les autres de 32768.
- Les deux états R alternent sur toute l'unité : n n'est pas remis à zéro à chaque morceau.
- La seconde partie se trouve par la longueur de la première, et ses bits bruts se lisent depuis le tout dernier
  octet.
- Les blocs de prédiction partent de 0, les morceaux de step partent de F.
- Un morceau de step −1 fait quand même apprendre (0, 0) aux filtres.
- `d` se calcule avec les poids courants, pour les échantillons passés aussi.
- `/` tronque dans le filtre ; `floor` et `>>` arrondissent vers le bas partout ailleurs.
- H est fait des octets tels qu'écrits, pas de valeurs réencodées.
- Les contrôles dans une unité partent de `fields_check`, pas de 0xFFFF.
- Le code en dB d'un gain est décalé de un : 0 est le silence, 1 est 0 dB.
- Borner toute taille lue dans le fichier avant de réserver de la mémoire.

## 4.4 État du projet au 26 décembre 2026

| Sujet | État |
|---|---|
| Blocs, HEAD, UNIT, AUDIO, DIGEST, PROGRAMME, MOTION, SOURCE | écrits par l'encodeur, lus par le décodeur de référence |
| CURVES | lu par le décodeur de référence ; écrit seulement par des programmes de test |
| `level` d'une présentation | écrit par l'encodeur ; le décodeur de référence s'y fie si on lui demande une présentation |
| Échantillons de 24 bits seulement, mesures à 48 kHz seulement | les 32 bits et les autres fréquences sont des points ouverts |
| Mode avec perte, *trims* et réduction, MP4, moteur de rendu de référence | pas encore définis |

**Brevets.** Rien ne garantit que le format soit libre de tout brevet, en particulier pour la prédiction entre
éléments, qui peut être laissée de côté (`tools` = 0). Aucun juriste n'a relu le format. `opy-encode` emploie
cette prédiction par défaut ; `--no-cross-prediction` l'éteint. Lire l'[avis](decoder/README.md#patent-notice)
avant de distribuer une implémentation.

## Licence

Apache-2.0, voir [LICENSE](LICENSE).
