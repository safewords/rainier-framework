import Empty from './Empty.vue'

/** The one line shown where a list has nothing to show. It says why. */
export default { title: 'Parts/Empty', component: Empty, render: (args) => ({ components: { Empty }, setup: () => ({ args }), template: '<Empty>{{ args.text }}</Empty>' }) }

export const Default = { args: { text: 'Nothing recorded yet.' } }
export const LongText = { args: { text: 'No sessions yet. They need real user monitoring on (LOOKOUT_RUM) and the page script loaded, and a visitor whose browser allowed it.' } }
