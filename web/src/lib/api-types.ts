// Generated from docs/openapi.json by `npm run types`. Do not edit.

export type CanceledInstance = { id: string; state: string }

export type Cancellation = Record<string, unknown>

export type ChangedInstance = { processInstanceId: string; state: string; stuck: boolean }

export type ChangedJob = { id: string; processInstanceId?: string | null; retries: number }

export type ChangedTask = { lockExpiresAt?: string | null; processInstanceId: string; retries?: number | null }

export type Completion = { variables?: Record<string, NewVariable> | null }

export type Definition = { id: string; key: string; version: number }

export type DefinitionPage = { items: Array<ProcessDefinition>; next?: string }

export type Deployment = { definitions: Array<NewDefinition>; id: string; warnings: Array<ModelDiagnostic> }

export type DeploymentFile = { content: string; name: string }

export type DeploymentRequest = { files: Array<DeploymentFile>; name: string }

export type ExternalCompletion = { localVariables?: Record<string, NewVariable> | null; variables?: Record<string, NewVariable> | null; workerId: string }

export type ExternalTask = { businessKey?: string | null; createdAt: string; definition: Definition; elementId: string; errorMessage?: string | null; id: string; lockExpiresAt: string; moreVariables?: boolean; notSet: Array<string>; priority: number; processInstanceId: string; retries?: number | null; topic: string; workerId: string } & { variables: Record<string, Variable> }

export type ExternalTaskItem = { businessKey?: string | null; createdAt: string; definition: Definition; elementId: string; errorMessage?: string | null; id: string; lockExpiresAt?: string | null; notSet: Array<string>; priority: number; processInstanceId: string; retries?: number | null; topic: string; workerId?: string | null }

export type ExternalTaskPage = { items: Array<ExternalTaskItem>; next?: string }

export type Failure = { errorDetails?: string | null; errorMessage?: string | null; retries: number; retryTimeout?: number; workerId: string }

export type FetchRequest = { maxTasks?: number; numbers?: string; topics: Array<WantedTopic>; waitTimeout?: number; workerId: string }

export type FetchedTasks = { tasks: Array<ExternalTask> }

export type FormRef = { binding: string; id: string; version?: number | null; versionTag?: string | null }

export type Info = { name: string; node: string; version: string }

export type Instance = { businessKey?: string | null; definition: Definition; endedAt?: string | null; id: string; moreWaiting: boolean; startedAt: string; state: string; stuck: boolean; waiting: Array<Waiting> }

export type InstanceItem = { businessKey?: string | null; definition: Definition; endedAt?: string | null; id: string; startedAt: string; state: string; stuck: boolean }

export type InstancePage = { items: Array<InstanceItem>; next?: string }

export type InstanceRequest = { businessKey?: string | null; definitionId?: string | null; definitionKey?: string | null; definitionVersion?: number | null; variables?: Record<string, NewVariable> | null }

export type Job = { dueAt?: string; error?: JobError | null; kind: string; nextAttemptAt?: string | null; priority: number; retries: number }

export type JobError = { code: string; message: string }

export type JobItem = { dueAt?: string; error?: JobError | null; kind: string; nextAttemptAt?: string | null; priority: number; retries: number } & { createdAt: string; definition?: Definition | null; elementId?: string | null; id: string; processInstanceId?: string | null }

export type JobPage = { items: Array<JobItem>; next?: string }

export type JobRetries = { retries: number }

export type LockExtension = { lockDuration: number; workerId: string }

export type MessageRequest = { businessKey?: string | null; correlationVariables?: Record<string, NewVariable> | null; localCorrelationVariables?: Record<string, NewVariable> | null; localVariables?: Record<string, NewVariable> | null; name: string; processInstanceId?: string | null; variables?: Record<string, NewVariable> | null }

export type ModelDiagnostic = { code: string; column?: number | null; elementId?: string | null; file: string; line?: number | null; message: string; severity: string }

export type NewDefinition = { file: string; id: string; key: string; version: number }

export type NewVariable = { converted?: boolean; type?: string; value: unknown }

export type Problem = { cause?: string | null; code: string; detail: string; diagnostics?: Array<ModelDiagnostic>; elementId?: string | null; status: number; title: string }

export type ProcessDefinition = { createdAt: string; deploymentId: string; id: string; key: string; name?: string | null; startable: boolean; version: number; versionTag?: string | null }

export type ProcessDefinitionDetails = ProcessDefinition & { messages?: Array<WaitingMessage> | null; moreMessages: boolean; nextStartAt?: string | null; removedStarts: number }

export type SentMessage = { processInstanceId: string; result: string; state: string; stuck: boolean }

export type StartedInstance = { definitionId: string; id: string; state: string; stuck: boolean }

export type TaskRetries = { retries: number }

export type UserTask = { assignee?: string | null; candidateGroups: Array<string>; candidateUsers: Array<string>; createdAt: string; definition: Definition; deploymentId: string; dueAt?: string | null; elementId: string; followUpAt?: string | null; formKey?: string | null; formRef?: FormRef | null; id: string; name?: string | null; notSet: Array<string>; priority: number; processInstanceId: string }

export type UserTaskPage = { items: Array<UserTask>; next?: string }

export type Variable = { converted?: boolean; omitted?: string; size?: number; type: string; value?: unknown }

export type Variables = { next?: string; variables: Record<string, Variable> }

export type Waiting = { attachedTo?: string | null; elementId: string; elementType: string; id: string; job?: Job | null; messageName?: string | null; missingFlows?: Array<string> | null; moreMissingFlows?: boolean | null; topic?: string | null; waitsFor: string }

export type WaitingMessage = { moreWaiting: boolean; name: string; waiting: number }

export type WantedTopic = { lockDuration: number; topic: string; variables?: Array<string> }
