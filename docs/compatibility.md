# Compatibilidad con clientes NZB

Probado el 2026-11-29 con `scripts/client-compat.sh` (Docker): el motor real
publica contenido sintético en el servidor NNTP simulado y el cliente descarga
cada NZB con su **configuración por defecto** (salvo la extracción, desactivada
porque el contenido sintético no son archivos RAR reales). Después se
restauran los nombres con `reborn restore` y se comprueba el SHA-256 de cada
archivo.

Casos: archivo único, set de volúmenes RAR (`.part1.rar`, `.part2.rar`) y set
de dos archivos del mismo tipo (`Episode 1.mkv`, `Episode 2.mkv`), cada uno con
nombre original y con nombres aleatorios.

| Cliente | Versión | Nombre original | Aleatorio: único | Aleatorio: set RAR | Aleatorio: 2 × .mkv |
|---|---|---|---|---|---|
| SABnzbd | 5.1.3 | ✅ 5/5 | ✅ | ✅ | ✅ |
| NZBGet | 26.3 (por defecto) | ✅ 5/5 | ✅ | ✅ | ❌ uno se sobrescribe |
| NZBGet | 26.3, `RenameAfterUnpack=no` | ✅ 5/5 | ✅ | ✅ | ✅ |

Todos los archivos descargados son idénticos bit a bit al original (SHA-256).

> Validación con servidor NNTP **simulado** y clientes **reales**. No sustituye
> la validación con un proveedor Usenet real.

## Comportamientos observados

- **SABnzbd** renombra un archivo único con nombre ofuscado al nombre del
  trabajo (`random-single.mkv`). `reborn restore` lo localiza por tamaño y
  SHA-256 y lo renombra.
- **NZBGet 26.3** con `RenameAfterUnpack=yes` (por defecto) renombra los
  archivos de vídeo con nombre ofuscado al nombre del NZB. Con dos vídeos en el
  mismo trabajo, el segundo **sobrescribe** al primero (pérdida de datos en el
  cliente). Los volúmenes `.rar`, `.7z`, `.zip` y `.par2` no se renombran
  (`RenameIgnoreExt`). El código de la rama de desarrollo de NZBGet ya evita
  colisiones (`.duplicateN`) y omite colecciones ambiguas.
  **Recomendación**: desactiva `RenameAfterUnpack` al descargar NZB que
  contengan varios archivos del mismo tipo (todo se publica con nombres
  aleatorios, D29). La CLI
  y la aplicación avisan cuando un trabajo está en ese caso.

## Esquema de nombres aleatorios

Un identificador aleatorio de 128 bits **por trabajo** (persistido), seguido
del sufijo de volumen o la extensión:

| Original | Publicado |
|---|---|
| `Mis Vacaciones.mkv` | `<id>.mkv` |
| `Copia.part01.rar`, `Copia.part02.rar` | `<id>.part01.rar`, `<id>.part02.rar` |
| `datos.7z.001` | `<id>.7z.001` |
| `Copia.vol00+01.par2` | `<id>.vol00+01.par2` |
| `Episodio 1.mkv`, `Episodio 2.mkv` | `<id>-1.mkv`, `<id>-2.mkv` |

Así los conjuntos de volúmenes siguen siendo extraíbles (los extractores
localizan los volúmenes por nombre) y los clientes reconocen el tipo de
archivo. Se expone la **extensión** (tipo de archivo), nunca el nombre.

## Reproducir

```sh
scripts/client-compat.sh sab
scripts/client-compat.sh nzbget
NZBGET_RENAME=no scripts/client-compat.sh nzbget
KEEP=1 scripts/client-compat.sh sab     # conserva la carpeta de trabajo
```
