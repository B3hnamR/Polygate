// Compile-time parity only. Keep the dashboard independent of backend modules.
import type { MailDeliveryStatus as Contract } from '../../shared/contracts/types'
import type { MailDeliveryStatus as Reference } from '../../backend/providers/zai/mail'

type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends
  (<T>() => T extends B ? 1 : 2) ? true : false
type Assert<T extends true> = T
export type DeliveryContractMatches = Assert<Equal<Contract, Reference>>
