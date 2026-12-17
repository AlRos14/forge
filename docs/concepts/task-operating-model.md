# Modelo operativo de tareas y experiencia de usuario

Decisión de producto aceptada por el propietario: 2026-11-07.
Estado: contrato objetivo aprobado; PR1–PR4 implementados y el circuito de
intervención de PR5 disponible; el flujo guiado de preparar plan y aprobar y
ejecutar está integrado, a la espera de la aceptación de runtime. No autoriza
operaciones sobre la Task FirePOS real ni sustituye la validación de runtime
diferida.
Baseline de análisis: `fd599647`. El contrato de runtime actual sigue en
[Architecture](../architecture.md). La transición se detalla en el
[plan de implementación](../plans/task-coordination-and-guided-experience.md).

> Estado 0.9.0 (2026-11-17): el carril de verificación del coordinador, las
> decisiones humanas, el ciclo de feedback de PR y los carriles de fluidez
> (fallback entre Agents, micro-fix acotado y replan del coordinador) están
> implementados. Ver [Entrega orquestada](delivery-fluency.md) y
> [Ciclo de feedback de PR](pr-feedback-loop.md).

## Objetivo

El usuario expresa un resultado, sus restricciones y el grado de autonomía que
autoriza. Forge ayuda a preparar y ejecutar ese trabajo con un equipo adecuado.
El recorrido principal no exige diseñar manualmente roles, membresías,
WorkUnits, dependencias y sujetos de revisión antes de poder comenzar.

Esos hechos siguen siendo explícitos y durables dentro de Forge. Su edición
manual se conserva como modo avanzado, con las mismas reglas de autoridad.
Automatizar su preparación no equivale a eliminar sus controles.

## Vista principal de una tarea

Overview prioriza la situación y el siguiente paso actuales. Las decisiones
humanas abiertas conservan sus opciones y consecuencias exactas; las preguntas
generadas sobre revisión muestran los títulos de hallazgos cuando sus referencias
se pueden resolver. La pregunta original y sus identificadores quedan en los
detalles técnicos. Una decisión histórica no se presenta como autorización
vigente ni un cierre sin respuesta como una opción elegida.

Cuando el presupuesto del coordinador está agotado, su ampliación explícita
queda accesible junto al trabajo pendiente, con las mismas comprobaciones de
owner/admin, versión e idempotencia. Ampliar turnos no responde preguntas humanas,
no cambia las otras cuotas y no autoriza acciones externas.

El plan completo, el historial de decisiones, las unidades canceladas, el equipo,
los Gates y los diagnósticos se consultan mediante desplegables cerrados. Los
controles de preparar y aprobar un plan siguen visibles cuando son el paso
actual. Cargar datos o fallar al consultarlos no equivale a una tarea vacía,
ausencia de bloqueos o aceptación de la entrega. Mientras se cargan las
unidades, Overview indica que está consultando la actividad y evita presentar
una recuperación como parada. La lista calcula las dependencias de revisión
una vez por petición autorizada. El inicio de un trabajo vuelve a comprobar
sus propias condiciones con los datos vigentes.

## Responsabilidades

| Participante | Responsabilidad | Límite |
|---|---|---|
| Humano / Product Owner | Objetivo, restricciones, autorización, decisiones de negocio y aceptación humana cuando se requiera | No necesita operar cada transición técnica |
| Project Copilot | Interlocución del proyecto, aclarar requisitos, preparar tareas/equipo, decisiones entre tareas y asistencia al intervenir | No dirige por una segunda vía la ejecución de una tarea activa |
| Orquestador de la tarea | Preparar el desglose, coordinar todo el ciclo, reaccionar a evidencia y bloqueos, proponer ajustes y organizar correcciones/entrega | No se autoasigna permisos, no redefine requisitos de negocio ni escribe resultados de Gates |
| Implementadores y especialistas | Resolver WorkUnits concretos y producir entregables/evidencias | No actúan fuera de su asignación ni se aprueban a sí mismos |
| Revisor / Calidad | Evaluar resultados y detectar defectos de implementación, planificación, coordinación o requisitos | No modifica la entrega revisada ni decide unilateralmente excepciones de negocio |
| Forge | Aplicar políticas, autoridad, persistencia, dispatch, límites, revisión, Gates y recuperación | No sustituye la cognición del harness por decisiones heurísticas ocultas |

El Orquestador no es únicamente un diseñador de planes. Supervisa el avance
hasta la entrega o una decisión humana. Puede coordinar investigación, diseño,
implementación, revisión y recuperación según el alcance autorizado.

Roles y capacidades son configurables. Las etiquetas de esta tabla expresan
responsabilidades, no nuevos nombres especiales ni tipos obligatorios de Agent.
Un mismo Agent puede asumir responsabilidades distintas en intentos diferentes,
respetando separación de alcance e independencia de revisión.

## Proyecto: configurar una vez, reutilizar de forma visible

El proyecto contiene un equipo predeterminado: roles, Actors elegibles, responsable
de coordinación, rutas de calidad y límites. Reutilizar los defaults y capacidades
existentes; no crear un segundo directorio de asignaciones ni recuperar Project
Agent/Main Agent. El Agent de Copilot y el coordinador pueden coincidir como
identidad, pero sus delegaciones y contextos son distintos.

El alta guiada pide solo lo que falte. Una plantilla de equipo puede preparar
una propuesta de roles y miembros; el humano confirma autoridad y agentes.
El sistema no elige cuentas ajenas, amplía capacidades ni activa proveedores por
la descripción textual del objetivo. Cambiar defaults no reescribe tareas activas.

Al crear una tarea se captura una versión del equipo y de la política aprobados.
Si un cambio posterior afecta a trabajo pendiente, se muestra el efecto y se
revalida antes de admitirlo; no hay reasignaciones silenciosas.

## Tarea: objetivo, equipo y autorización

Entrada principal:

1. Resultado esperado y criterios de aceptación.
2. Restricciones: alcance, repositorio/contexto, lectura/escritura y acciones
   externas permitidas. La planificación de FirePOS puede ser solo lectura y
   producir Artifacts, sin permitir cambios Git.
3. Equipo del proyecto, con el coordinador y especialistas visibles por nombre.
4. Modo: **Preparar plan** o **Preparar y ejecutar** dentro de los límites.

Preparar plan permite coordinación y lectura autorizadas; no inicia trabajo
ordinario, escritura de repositorio, integración, merge ni operaciones externas.
El humano ve el desglose con sus WorkUnits propuestas y puede aprobarlo y
ejecutarlo, ajustarlo o pedir cambios. Aprobar y ejecutar es una acción humana
explícita que crea las WorkUnits del plan exacto y solicita el dispatch normal;
no exige guardar antes un modo distinto ni ejecuta trabajo al cargar la página.
Preparar y ejecutar delega el desglose y el avance permitido; no elimina las
aprobaciones reservadas ni amplía el alcance si el plan encuentra trabajo nuevo.

La aprobación y ejecución reutiliza el plan inspeccionado con las versiones
vigentes de Task y autorización. Un cambio solo de modo puede reutilizar el
mismo plan mediante esa acción humana explícita; un cambio incompatible de
equipo, alcance, envelope o versiones devuelve un error concreto y no
materializa el plan.

No exigir información innecesaria para el tipo de tarea. Un repo no es requisito
universal para investigación o entregables en Artifacts. Si falta acceso,
capacidad o un Actor, preguntar por ese bloqueo concreto.

El alcance puede asociar varios repositorios del Proyecto como `primary`,
`affected` o `context`. El repositorio primary se copia a Tasks nuevas y las
subtareas heredan la selección de su padre. Los repositorios context son de
solo lectura. Cada WorkUnit puede limitarse a repositorios primary/affected
concretos; después de una Execution, cambiar el alcance de la Task requiere un
replan versionado. Antes de una Execution, un cambio no puede quitar un
repositorio seleccionado explícitamente por un WorkUnit ni convertirlo en
context.

Después de una Execution, el cambio de repositorios sigue el replan del
coordinador. Forge compara la revisión y el digest originales con el conjunto
actual; si cambia el alcance o la autoridad, solo la decisión Human exacta de
ese plan permite aprobarlo y ejecutarlo. La integración parcial y el estado de
PR por repositorio siguen visibles mientras TaskLifecycle espera todos los
resultados requeridos.

## Arranque y coordinación

Un turno de coordinación debe poder admitirse desde Task + equipo + autorización,
sin exigir previamente los WorkUnits de implementación que precisamente debe
preparar. Sus intentos deben identificar Task, Actor, TaskRole/configuración,
solicitante o evento, versión de autorización, contexto, harness y resultado.

La dirección arquitectónica propuesta es evolucionar los wakes/intentos durables
del Orchestrator hacia turnos de gestión acotados a la Task, reutilizando el
plumbing seguro de harness/delegación de Copilot cuando corresponda. No crear
WorkUnits de relleno para conseguir arrancar ni otro scheduler paralelo.
La frontera técnica exacta se confirma en la fase de contrato del plan.

Una ejecución de trabajador sigue requiriendo WorkUnit creado y asignado antes
de arrancar, Actor elegible, versión exacta y WorkspaceLease cuando corresponda.
Un turno de gestión no concede autoridad de trabajador ni acceso de escritura.
La coordinación produce acciones tipadas; Forge las valida y aplica como hechos
durables. No crea permisos a partir del texto generado por el agente.

La autorización inicial y la política determinan qué acciones se materializan
solas y cuáles quedan como propuestas. Los roles/membresías ya autorizados pueden
instanciarse desde el equipo mediante un servicio determinista; el coordinador
no puede inventar capacidades o concederse nuevos destinos.

## Flujo, calidad y devolución

```mermaid
flowchart TD
  H[Objetivo y autorización humana] --> O[Orquestador prepara y coordina]
  O --> W[Trabajo asignado a especialistas]
  W --> Q[Revisión de calidad]
  Q -->|Defecto de entrega| C[Corrección en el rol responsable]
  C --> Q
  Q -->|Defecto del plan o coordinación| O
  Q -->|Requisito ambiguo o decisión fuera de autoridad| D[Decisión humana]
  D --> O
  Q -->|Aprobación y evidencia suficientes| E[Entrega]
  P[Project Copilot] <-->|Preparación y asistencia al humano| H
```

La devolución tiene destinatario y efecto definidos. Un hallazgo puede requerir
corrección de entrega, revisión del plan, intervención de un especialista o decisión
humana. El usuario no necesita cablear de nuevo el circuito en cada ronda.

Calidad emite solicitudes estructuradas con informe/evidencia exactos, categoría,
resultado afectado, ruta autorizada y condición de resolución. Forge registra,
valida y enruta el trabajo. Un mensaje o handoff informativo no se presenta como
una asignación ejecutable. La interfaz distingue «notificado», «trabajo creado»,
«asignado», «en ejecución», «resuelto» y «requiere decisión» como proyecciones de
hechos reales, sin fingir que enviar un mensaje arrancó otro agente.

La política define destinos y rutas de retorno, presupuestos y condiciones de
parada. Si el hallazgo supera el alcance autorizado, se pide decisión humana. Un
fallo técnico no equivale a un informe request_changes; una aprobación antigua
no valida un resultado nuevo. Conservar independencia, resultados inmutables,
review lines, manifiestos y Gates exactos.

Forge mantiene además un presupuesto por cadena de calidad, separado
del presupuesto global de la Task y del límite de ocho reworks exactos. Los
informes de una misma review line comparten ruta aunque cambien la categoría o
el TaskRole destino. Si tres solicitudes aún pendientes apuntan en orden a los
roles A, B y A, la tercera queda en `requires_human`; la solicitud conserva los
IDs exactos de la cadena y una razón inspeccionable. Agotar cualquier límite o
que el consumidor durable descubra un destino/membresía no utilizable también
produce una solicitud durable para decisión humana. La detección compara IDs
de TaskRole; las etiquetas de rol no conceden autoridad.

Replanificar conserva la historia: crear o sustituir solo trabajo futuro seguro,
registrar qué requisitos/entregas cambian y qué revisión debe repetirse. No editar
un alcance en ejecución ni invalidar silenciosamente trabajo ya aprobado. Los
trabajadores activos continúan sujetos a sus asignaciones admitidas.

## Automatización e intervención humana

El ciclo normal no pide al humano aceptar cada paso técnico. El trabajador puede
presentar entrega; Forge registra la finalización técnica cuando se cumpla el
contrato verificable y despierta al siguiente participante autorizado. Esto no
es aprobación de calidad ni de negocio. El modo manual sigue disponible.

Son intervenciones justificadas: objetivo ambiguo, permisos insuficientes,
cambio de alcance, discrepancia sin resolver, evidencia insuficiente, agotamiento
de presupuesto o acciones que el usuario reservó. Mostrar problema, evidencia,
opciones y efecto de cada decisión; continuar después desde el punto durable.

Project Copilot puede explicar o ayudar a preparar esa respuesta. Cualquier
cambio que proponga a una tarea activa entra por el mismo circuito versionado de
intervención de la Task. No modifica por detrás el plan vigente ni crea una
segunda cola de órdenes independiente del Orquestador.

## Experiencia de usuario obligatoria

- En Proyecto, una entrada clara **Equipo y flujo de trabajo**; **Añadir rol**
  visible en la cabecera y plantillas explicadas. Configuración avanzada plegable.
- Cada Actor se muestra por nombre, harness y host relevante; ID solo en detalles
  o al copiar referencia. Nombres iguales deben desambiguarse sin exponer secretos.
- En Task vacía, ofrecer preparar un plan o preparar y ejecutar; no bloquear
  primero con «no WorkUnits». El plan ya contiene las WorkUnits propuestas. Si
  falta coordinador/equipo, guiar su selección concreta.
- Vista principal: objetivo, equipo, plan/avance, resultado y próxima acción.
  Roles técnicos, raw IDs, Executions y leases permanecen accesibles en detalles.
- El flujo principal tiene dos pasos visibles: **Preparar plan** y **Aprobar y
  ejecutar**. No se pide al humano crear/materializar WorkUnits y después pulsar
  Start. La aprobación ejecuta mediante el dispatcher normal; el trabajo Humano
  permanece pendiente para su persona. Rechazar la propuesta sigue disponible.
  La nota opcional es solo de rechazo; no se envía como rationale al ejecutar.
- Una acción principal acorde al estado: preparar plan, aprobar y ejecutar,
  ejecutar plan aprobado, reintentar preparación de ejecución, reanudar,
  resolver bloqueo o revisar entrega. Pausar/cancelar tienen efectos explicados.
  Una autorización ligada a un Project batch no expone ejecución genérica de
  plan, ni siquiera con el batch revocado o completado: se usan sus controles.
  Un replan de alcance o autoridad sin Proposal genérico se resuelve con su
  decisión Human exacta en los registros de replan, no con la ejecución genérica.
- La UI no ejecuta un plan al cargar la página ni al guardar autorización. Usa
  las versiones exactas y la autoridad actual. Si la Task está pausada, primero
  se reanuda; si el plan materializado no logró preparar el launch y conserva al
  menos una WorkUnit abierta asignada a un Agent, se ofrece **Reintentar
  preparación de ejecución** sin duplicar WorkUnits. Trabajo completado, Humano,
  sin asignar, cancelado o con datos sin resolver no ofrece ese reintento.
- «Start ready work» requiere datos de WorkUnits resueltos y al menos una
  WorkUnit abierta asignada a un Agent. No es la acción principal cuando el plan
  aún no se ejecutó, solo quedan WorkUnits canceladas/completadas/Humanas o la
  autorización pertenece a un Project batch. La guía apunta a ejecutar el plan,
  usar los controles del batch o preparar uno nuevo.
- Estado comprensible: quién trabaja, sobre qué entrega, qué espera y por qué.
  No inferir avance del número de Executions ni reemplazar TaskLifecycle.
  Un dispatch en `running` no demuestra que haya agentes activos: solo una
  WorkUnit abierta con `active_execution_ids` no vacío se presenta como
  ejecución cognitiva activa.
- La integración de resultados completados se muestra con su hecho durable:
  pendiente si no existe intento, en curso si el último intento corre, y
  conflicto/fallo/rechazo cuando el último intento terminó así. Una WorkUnit
  completada que requiere integración y todavía no tiene integración exitosa no
  se presenta como ejecución de un agente; la UI muestra que espera el carril de
  integración (`integration.pending`, `integration.running`,
  `integration.conflict`, `integration.failed`, `integration.rejected`). Un
  recibo terminal de auto-integración registrado antes de la fila padre se
  proyecta con su `failure_code`/`failure_message`; un intento manual más nuevo
  o una integración exitosa real lo sustituye.
- En un plan materializado con `review_checkpoints` y sin review line, la
  sección de calidad usa los checkpoints y la cobertura durables: espera el
  rango integrado exacto, muestra la revisión automática e independiente por
  checkpoint y solo se marca completa cuando la cobertura durable está
  satisfecha/unchanged/not_required. Estados `blocked`/`findings_open` no se
  presentan como PASS, y Task Done no implica por sí solo una revisión aprobada.
  No pide crear manualmente un sujeto revisor adicional; la revisión formal de
  resultados mantiene sus propias review lines y veredictos cuando existen.
- Un fallo del wake del coordinador se muestra como bloqueo operativo accionable
  con el ID del wake y el error registrado
  (`coordination.orchestrator_failure`). Un wake posterior completado sin
  acciones no resuelve por sí solo el fallo; el aviso desaparece únicamente
  cuando existe progreso durable posterior, como una WorkUnit actualizada, un
  plan/materialización nuevo, una solicitud de coordinación con resultado o una
  integración registrada. Cancelar o completar la Task conserva la historia y no
  reintroduce el aviso como estado actual.
- El usuario puede inspeccionar/editar manualmente el plan dentro de su autoridad.
  El modo avanzado no es un prerrequisito oculto del flujo normal.

## Autoridad, durabilidad y compatibilidad

TaskLifecycle permanece como única autoridad de progreso de Task. Propuesta,
turno de gestión, revisión y dispatch tienen sus estados operativos propios,
no un segundo task.status. La propuesta de desglose puede ser un Artifact de
entrada; tras materializarse, WorkUnits y dependencias durables son autoridad.
No se introduce sincronización obligatoria con un segundo plan canónico.
SSE comunica hechos; no decide permisos o transiciones.

Cada admisión, acción, devolución y decisión es idempotente y versionada. Pause,
resume, cancelación, revocación, caída del harness, proveedor incierto y reinicio
conservan la identidad del efecto. No repetir una acción externa para reconstruir
una conversación. Establecer límites de rondas, turnos, presupuesto, tiempo y
concurrencia; una nueva ruta no permite evadir el límite existente de rework.

Preservar usuarios, roles, IDs, tareas y evidencia existentes mediante migraciones
aditivas. No activar automatización retroactivamente. Los modos avanzados y los
flujos manuales existentes siguen funcionando; cambios públicos deliberados se
documentan en CHANGELOG. No renombrar Forge ni reintroducir Execution purpose.

## Recommended automatic delivery

Project Workers exposes a recommended workflow with an explicit primary Agent
coordinator, correction destination and reviewer. Saving configures the existing
role capabilities and automatic rework routes. New Tasks copy the coordinator as a
preference, with manual coordination and no provider authority until preparation.
Preparing the first plan authorizes preparation/execution and requests the first
coordinator plan; the plan still passes deterministic allocation and authority
checks. In prepare-and-execute mode Forge may execute it within the saved limits;
otherwise the Human approves and executes the exact plan. Editing a Project
template does not rewrite existing Tasks.

New Task defaults allow 32 coordinator turns (preparation and automatic wakes), 64
quality requests, 16 correction/reassessment rounds, 16 requests per route, and
16 planned WorkUnits (configurable up to 64). Existing Task budgets are preserved.
Owners/admins can adjust limits from the Task panel or authorize eight extra
rounds. Versioned, idempotent updates retain counters and receipts; only
budget-exhausted work is requeued. Permission, scope, cycle, revocation and Gate
restrictions remain in force. Extending a limit is never a merge authorization.
