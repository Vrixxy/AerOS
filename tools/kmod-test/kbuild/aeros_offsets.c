// Field offsets and sizes of the Linux 6.12 structures AerOS fills in or
// reads for modules; tools/kmod-test/gen-layout.py turns them into
// kernel/src/kmod_layout.rs.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/mutex.h>
#include <linux/spinlock.h>
#include <linux/wait.h>
#include <linux/timer.h>
#include <linux/workqueue.h>
#include <linux/completion.h>
#include <linux/interrupt.h>

#define L(name, value) const unsigned long aeros_layout_##name __used = (value);
#define S(type) L(size_##type, sizeof(struct type))
#define O(type, field) L(type##__##field, offsetof(struct type, field))

S(mutex) S(wait_queue_head) S(timer_list) S(work_struct) S(delayed_work)
S(completion) S(list_head) S(device) S(pci_dev) S(pci_driver) S(pci_device_id) S(resource)
O(timer_list, expires) O(timer_list, function) O(timer_list, flags)
O(work_struct, data) O(work_struct, entry) O(work_struct, func)
O(delayed_work, timer) O(delayed_work, wq) O(delayed_work, cpu)
O(wait_queue_head, head) O(completion, done) O(completion, wait)
O(device, parent) O(device, init_name) O(device, driver) O(device, driver_data)
O(device, dma_mask) O(device, coherent_dma_mask) O(device, bus_dma_limit) O(device, release)
O(pci_dev, bus) O(pci_dev, devfn) O(pci_dev, vendor) O(pci_dev, device)
O(pci_dev, subsystem_vendor) O(pci_dev, subsystem_device) O(pci_dev, class)
O(pci_dev, revision) O(pci_dev, hdr_type) O(pci_dev, pin) O(pci_dev, driver)
O(pci_dev, dma_mask) O(pci_dev, dev) O(pci_dev, irq) O(pci_dev, resource)
O(pci_dev, current_state)
O(pci_driver, name) O(pci_driver, id_table) O(pci_driver, probe) O(pci_driver, remove)
O(pci_driver, driver)
O(pci_device_id, vendor) O(pci_device_id, device) O(pci_device_id, subvendor)
O(pci_device_id, subdevice) O(pci_device_id, class) O(pci_device_id, class_mask)
O(pci_device_id, driver_data)
O(resource, start) O(resource, end) O(resource, name) O(resource, flags)
L(kobject_name, offsetof(struct device, kobj) + offsetof(struct kobject, name))

MODULE_LICENSE("GPL");
