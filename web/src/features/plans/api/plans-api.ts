import type { GoalControlRequest, GoalRequest, PlanView, TodosRequest } from '../../../shared/contracts'
import { del, get, post } from '../../../shared/api/client'

export function getPlan(threadId: string, signal?: AbortSignal): Promise<PlanView> {
  return get<PlanView>(`/v1/threads/${threadId}/plan`, signal ? { signal } : {})
}

export function updateGoal(threadId: string, goal: string): Promise<PlanView> {
  const body: GoalRequest = { goal }
  return post<PlanView>(`/v1/threads/${threadId}/goal`, body)
}

export function controlGoal(threadId: string, body: GoalControlRequest): Promise<PlanView> {
  return post<PlanView>(`/v1/threads/${threadId}/goal/control`, body)
}

export function clearGoal(threadId: string): Promise<PlanView> {
  return del<PlanView>(`/v1/threads/${threadId}/goal`)
}

export function updateTodos(threadId: string, todos: TodosRequest): Promise<PlanView> {
  return post<PlanView>(`/v1/threads/${threadId}/todos`, todos)
}
