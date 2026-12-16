// AerOS's PCI self-test module, built against Debian 6.12's headers: a
// normal PCI driver for QEMU's "edu" test device (1234:11e8). Its probe
// enables the device, maps BAR 0 and checks the identification and
// liveness registers; aeros_pci_result says how far it got.
#include <linux/module.h>
#include <linux/pci.h>

#define EDU_ID 0x00
#define EDU_LIVENESS 0x04

int aeros_pci_result;
EXPORT_SYMBOL(aeros_pci_result);

static void __iomem *registers;

static int edu_probe(struct pci_dev *pdev, const struct pci_device_id *id)
{
	u16 vendor;
	u32 identity, echo;
	int err;

	err = pci_enable_device(pdev);
	if (err)
		return err;
	pci_read_config_word(pdev, PCI_VENDOR_ID, &vendor);
	if (vendor != pdev->vendor || pci_resource_len(pdev, 0) < 0x100)
		return -ENODEV;
	registers = pci_iomap(pdev, 0, 0);
	if (!registers)
		return -ENOMEM;
	identity = ioread32(registers + EDU_ID);
	iowrite32(0x12345678, registers + EDU_LIVENESS);
	echo = ioread32(registers + EDU_LIVENESS);
	dev_info(&pdev->dev, "edu %04x:%04x id %08x liveness %08x irq %d bar0 %llx+%llx\n",
		 pdev->vendor, pdev->device, identity, echo, pdev->irq,
		 (unsigned long long)pci_resource_start(pdev, 0),
		 (unsigned long long)pci_resource_len(pdev, 0));
	if ((identity & 0xff) != 0xed || echo != ~0x12345678u)
		return -EIO;
	aeros_pci_result = 1;
	return 0;
}

static void edu_remove(struct pci_dev *pdev)
{
	pci_iounmap(pdev, registers);
	pci_disable_device(pdev);
	aeros_pci_result |= 2;
}

static const struct pci_device_id edu_ids[] = {
	{ PCI_DEVICE(0x1234, 0x11e8) },
	{ }
};
MODULE_DEVICE_TABLE(pci, edu_ids);

static struct pci_driver edu_driver = {
	.name = "aeros_edu",
	.id_table = edu_ids,
	.probe = edu_probe,
	.remove = edu_remove,
};

static int __init aeros_pci_init(void)
{
	int err = pci_register_driver(&edu_driver);

	if (err)
		return err;
	if (aeros_pci_result != 1)
		return -ENODEV;
	pci_unregister_driver(&edu_driver);
	return aeros_pci_result == 3 ? 0 : -EIO;
}

module_init(aeros_pci_init);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("AerOS .ko loader PCI self-test (QEMU edu device)");
